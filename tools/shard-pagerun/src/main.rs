//! shard-pagerun: run JavaScript in an open browser or Electron window.
//!
//! The contract lives in TOOL.md. Keep HELP below in step with it.

mod cdp;

use cdp::{Client, Endpoint};
use serde_json::{json, Value};
use std::ffi::OsString;
use std::fs;
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

const NAME: &str = "shard-pagerun";

const HELP: &str = r#"shard-pagerun: run JavaScript in an open browser or Electron window.

usage:  shard-pagerun [options] [<script>]

The browser must already be running with --remote-debugging-port=<port>.

input:  the script, as an argument or on stdin. Top-level await works.
output: the value of the last expression as one line of JSON, the way
        JSON.stringify writes it. A promise is awaited. undefined prints null.

--page <text>        the page to use: text in its URL or title (any case), or
                     its id. Needed when more than one page is open.
--port <port>        debugging port on this computer. Default 9222.
--screenshot <file>  save a PNG of the page after the script runs.
--timeout <seconds>  give up after this long. Default 30.
--                   no more options, for a script that starts with -.

exit:   0 done, 1 the script threw or the browser or page can't be used (JSON
        error on stderr, with the open pages if it's about which one), 2 bad usage

example:
  shard-pagerun --page localhost:3000 'document.querySelectorAll("li").length'
  12
"#;

/// Names the script in stack traces, so its own lines can be told from the page's.
const SOURCE: &str = "shard-pagerun-script";
/// Turns the script's result into JSON inside the page, so dates and toJSON work as usual.
const TO_JSON: &str = r#"async function () { "use strict"; return JSON.stringify(await this); }"#;
/// Extra time for the browser to report that it stopped the script itself.
const GRACE: Duration = Duration::from_millis(500);
/// Most pages listed in an error.
const MAX_PAGES: usize = 20;
/// Longest title or URL listed in an error, in characters.
const MAX_LABEL: usize = 200;
/// Longest exception message shown, in characters.
const MAX_MESSAGE: usize = 2000;

struct Options {
    script: Option<String>,
    page: Option<String>,
    port: u16,
    screenshot: Option<PathBuf>,
    timeout: Duration,
}

/// Why the run failed. Always exit code 1.
#[derive(Debug)]
pub struct Failure {
    kind: &'static str,
    message: String,
    /// One more field for the error object.
    extra: Option<Box<(&'static str, Value)>>,
}

impl Failure {
    fn new(kind: &'static str, message: impl Into<String>) -> Failure {
        Failure {
            kind,
            message: message.into(),
            extra: None,
        }
    }
}

fn main() {
    let options = match parse(std::env::args_os().skip(1)) {
        Ok(Some(options)) => options,
        Ok(None) => {
            let _ = io::stdout().write_all(HELP.as_bytes());
            return;
        }
        Err(message) => fail(2, &Failure::new("usage", message)),
    };
    let (result, screenshot) = run(options).unwrap_or_else(|failure| fail(1, &failure));

    // The script has already done its work, so its result is printed even if the picture failed.
    let mut out = io::stdout().lock();
    let written = out.write_all(format!("{result}\n").as_bytes());
    match written.and_then(|()| out.flush()) {
        Err(e) if e.kind() != io::ErrorKind::BrokenPipe => {
            fail(1, &Failure::new("write", e.to_string()))
        }
        _ => {}
    }
    if let Err(failure) = screenshot {
        fail(1, &failure);
    }
}

/// `None` means help was asked for.
fn parse(mut args: impl Iterator<Item = OsString>) -> Result<Option<Options>, String> {
    let mut words: Vec<OsString> = Vec::new();
    let mut options = Options {
        script: None,
        page: None,
        port: 9222,
        screenshot: None,
        timeout: Duration::from_secs(30),
    };
    while let Some(arg) = args.next() {
        match arg.to_str() {
            Some("-h" | "--help") => return Ok(None),
            Some("--") => {
                words.extend(args);
                break;
            }
            Some("--page") => {
                let page = args.next().and_then(|v| v.into_string().ok());
                let page = page.filter(|p| !p.trim().is_empty());
                options.page = Some(page.ok_or("--page needs part of a URL or title, or an id")?);
            }
            Some("--port") => {
                let port = args.next().and_then(|v| v.to_str()?.parse().ok());
                options.port = port
                    .filter(|&p| p != 0)
                    .ok_or("--port needs a port number, 1 to 65535. Only this computer works")?;
            }
            Some("--screenshot") => {
                let file = args.next().filter(|f| !f.is_empty());
                options.screenshot = Some(file.ok_or("--screenshot needs a file")?.into());
            }
            Some("--timeout") => {
                options.timeout = args
                    .next()
                    .and_then(|v| v.to_str()?.parse().ok())
                    .filter(|s| (0.01..=86400.0).contains(s))
                    .map(Duration::from_secs_f64)
                    .ok_or("--timeout needs a number of seconds, 0.01 to 86400")?;
            }
            Some(flag) if flag.starts_with('-') => return Err(format!("unknown flag {flag}")),
            _ => words.push(arg),
        }
    }
    if words.len() > 1 {
        return Err("only one script argument is allowed, put quotes around it".into());
    }
    if let Some(script) = words.pop() {
        let script = script.into_string();
        options.script = Some(script.map_err(|_| "the script isn't valid text")?);
    }
    Ok(Some(options))
}

/// The script's result as JSON, and how the screenshot went.
fn run(options: Options) -> Result<(String, Result<(), Failure>), Failure> {
    let script = match options.script {
        Some(script) => script,
        None => read_stdin()?,
    };
    if script.trim().is_empty() {
        return Err(Failure::new("bad_input", "the script is empty"));
    }
    if let Some(file) = &options.screenshot {
        check_writable(file)?;
    }

    let deadline = Instant::now() + options.timeout;
    let endpoint = Endpoint::find(options.port, deadline)?;
    let path = pick(&endpoint.list()?, options.page.as_deref())?;
    let mut client = endpoint.attach(&path)?;

    let result = evaluate(&mut client, &script, deadline).map_err(|failure| {
        if failure.kind == "timeout" {
            let seconds = options.timeout.as_secs_f64();
            let message = format!(
                "the script didn't finish in {seconds}s. A promise may never settle, or the page may be showing a dialog"
            );
            return Failure::new("timeout", message);
        }
        failure
    })?;
    let screenshot = match &options.screenshot {
        Some(file) => capture(&mut client, file),
        None => Ok(()),
    };
    Ok((result, screenshot))
}

fn read_stdin() -> Result<String, Failure> {
    let mut bytes = Vec::new();
    io::stdin()
        .lock()
        .read_to_end(&mut bytes)
        .map_err(|e| Failure::new("read", e.to_string()))?;
    let text = String::from_utf8(bytes)
        .map_err(|_| Failure::new("bad_input", "the script isn't valid UTF-8"))?;
    Ok(text.trim_start_matches('\u{feff}').to_string())
}

/// Catches a bad path before the script has run and changed anything.
fn check_writable(file: &Path) -> Result<(), Failure> {
    let folder = file.parent().filter(|p| !p.as_os_str().is_empty());
    let problem = if file.is_dir() {
        "is a folder"
    } else if folder.is_some_and(|f| !f.is_dir()) {
        "is in a folder that doesn't exist"
    } else {
        return Ok(());
    };
    let message = format!("{} {problem}", file.display());
    Err(Failure::new("write", message))
}

/// Chooses one page and gives the path to connect to it.
fn pick(targets: &[Value], wanted: Option<&str>) -> Result<String, Failure> {
    let pages: Vec<Page> = targets.iter().filter_map(Page::read).collect();
    let Some(wanted) = wanted else {
        return match pages.as_slice() {
            [page] => page.path(),
            [] => Err(page_error("no_page", "the browser has no pages open", &[])),
            _ => {
                let message = format!("{} pages are open, choose one with --page", pages.len());
                Err(page_error("ambiguous_page", &message, &pages))
            }
        };
    };

    let lower = wanted.to_lowercase();
    // An exact match wins, or http://localhost/ could never be told from http://localhost/more.
    let exact = |p: &&Page| p.id == wanted || p.url == wanted || p.title == wanted;
    let mut matches: Vec<Page> = pages.iter().filter(exact).cloned().collect();
    if matches.is_empty() {
        let part = |p: &&Page| {
            p.url.to_lowercase().contains(&lower) || p.title.to_lowercase().contains(&lower)
        };
        matches = pages.iter().filter(part).cloned().collect();
    }
    match matches.as_slice() {
        [page] => page.path(),
        [] => {
            let message = format!("no open page has {wanted} in its URL or title");
            Err(page_error("no_page", &message, &pages))
        }
        _ => {
            let message = format!(
                "{} pages match {wanted}, use more of the URL or title, or an id",
                matches.len()
            );
            Err(page_error("ambiguous_page", &message, &matches))
        }
    }
}

#[derive(Clone)]
struct Page {
    id: String,
    title: String,
    url: String,
    socket: Option<String>,
}

impl Page {
    /// `None` for workers, extensions' background pages and developer tools windows.
    fn read(target: &Value) -> Option<Page> {
        let text = |key: &str| target[key].as_str().unwrap_or_default().to_string();
        let url = text("url");
        let kind = text("type");
        if !matches!(kind.as_str(), "page" | "webview") || url.starts_with("devtools://") {
            return None;
        }
        Some(Page {
            id: text("id"),
            title: unescape(&text("title")),
            url,
            socket: target["webSocketDebuggerUrl"].as_str().map(str::to_string),
        })
    }

    /// Only the path is used, so a browser can't send the connection to another computer.
    fn path(&self) -> Result<String, Failure> {
        self.socket
            .as_deref()
            .and_then(|url| url.strip_prefix("ws://"))
            .and_then(|rest| Some(rest[rest.find('/')?..].to_string()))
            .filter(|path| path.bytes().all(|b| b.is_ascii_graphic()))
            .ok_or_else(|| {
                let message = format!(
                    "the browser gave no usable debugger address for {}",
                    self.url
                );
                Failure::new("browser", message)
            })
    }
}

/// Chrome escapes titles as if they were going into HTML.
fn unescape(title: &str) -> String {
    title
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&#39;", "'")
        .replace("&amp;", "&")
}

fn page_error(kind: &'static str, message: &str, pages: &[Page]) -> Failure {
    let mut message = message.to_string();
    if pages.len() > MAX_PAGES {
        message.push_str(&format!(". Showing the first {MAX_PAGES}"));
    }
    let list = pages.iter().take(MAX_PAGES).map(|page| {
        json!({
            "id": page.id,
            "title": clip(&page.title, MAX_LABEL),
            "url": clip(&page.url, MAX_LABEL),
        })
    });
    Failure {
        kind,
        message,
        extra: Some(Box::new(("pages", list.collect()))),
    }
}

/// Runs the script and gives its result as JSON text.
fn evaluate(client: &mut Client, script: &str, deadline: Instant) -> Result<String, Failure> {
    let left = deadline.saturating_duration_since(Instant::now());
    client.set_deadline(deadline + GRACE);
    let params = json!({
        "expression": format!("{script}\n//# sourceURL={SOURCE}"),
        "replMode": true,
        "awaitPromise": true,
        "userGesture": true,
        // Stops a script that never gives the page back, like an endless loop.
        "timeout": left.as_millis() as u64 + 1,
    });
    let answer = client.call("Runtime.evaluate", params).map_err(|failure| {
        // When the browser stops a script itself, its error doesn't say why.
        if Instant::now() >= deadline {
            return Failure::new("timeout", "");
        }
        failure
    })?;
    check_exception(client, &answer)?;
    client.set_deadline(deadline);

    let result = &answer["result"];
    let Some(object) = result["objectId"].as_str() else {
        return plain(result);
    };
    let answer = to_json(client, object)?;
    check_exception(client, &answer)?;
    // JSON.stringify gives undefined for things like functions.
    let text = answer["result"]["value"].as_str().unwrap_or("null");
    Ok(cdp::mend(text))
}

fn to_json(client: &mut Client, object: &str) -> Result<Value, Failure> {
    let params = json!({
        "objectId": object,
        "functionDeclaration": TO_JSON,
        "awaitPromise": true,
        "returnByValue": true,
    });
    client.call("Runtime.callFunctionOn", params)
}

/// JSON for a result that isn't an object, matching JSON.stringify.
fn plain(result: &Value) -> Result<String, Failure> {
    match result["unserializableValue"].as_str() {
        Some("-0") => Ok("0".into()),
        Some(big) if big.ends_with('n') => {
            let message = "the result is a BigInt, which JSON can't hold. Use String() on it";
            Err(Failure::new("exception", message))
        }
        // NaN and the infinities are null, and so is undefined.
        _ => Ok(result["value"].to_string()),
    }
}

fn check_exception(client: &mut Client, answer: &Value) -> Result<(), Failure> {
    let details = &answer["exceptionDetails"];
    if details.is_null() {
        return Ok(());
    }
    let thrown = &details["exception"];
    let error = thrown["subtype"] == "error";
    // Something like {code: 5} is only described as "Object", so ask for what's in it.
    let contents = thrown["objectId"].as_str().filter(|_| !error);
    let contents = contents.and_then(|object| to_json(client, object).ok());
    let contents = contents.and_then(|a| Some(cdp::mend(a["result"]["value"].as_str()?)));
    let text = contents.unwrap_or_else(|| match &thrown["value"] {
        Value::String(text) => text.clone(),
        Value::Null => {
            let text = thrown["description"].as_str().or(details["text"].as_str());
            text.unwrap_or("unknown").to_string()
        }
        value => value.to_string(),
    });
    let (message, stack) = match text.find("\n    at ") {
        Some(end) if error => text.split_at(end),
        _ => (text.as_str(), ""),
    };
    // The script's own syntax errors have no stack, but the browser says where they are.
    let unparsed = thrown["className"] == "SyntaxError" && stack.is_empty();
    let line = script_line(stack).or_else(|| {
        let line = details["lineNumber"].as_u64().filter(|_| unparsed)?;
        Some(line + 1)
    });
    Err(Failure {
        kind: "exception",
        message: clip(message, MAX_MESSAGE),
        extra: line.map(|line| Box::new(("line", line.into()))),
    })
}

/// The line of the script nearest to where the error was thrown.
fn script_line(stack: &str) -> Option<u64> {
    let (_, rest) = stack.split_once(&format!("{SOURCE}:"))?;
    rest.split(':').next()?.parse().ok()
}

fn capture(client: &mut Client, file: &Path) -> Result<(), Failure> {
    let answer = client
        .call("Page.captureScreenshot", json!({"format": "png"}))
        .map_err(|mut failure| {
            if failure.kind == "timeout" {
                failure.message =
                    "the script finished, but the screenshot didn't. The window may be minimised or hidden".into();
            }
            failure
        })?;
    let png = answer["data"].as_str().and_then(cdp::decode_base64);
    let png = png.ok_or_else(|| Failure::new("browser", "the browser sent a broken screenshot"))?;
    fs::write(file, png)
        .map_err(|e| Failure::new("write", format!("can't write {}: {e}", file.display())))
}

fn clip(text: &str, max: usize) -> String {
    match text.char_indices().nth(max) {
        Some((end, _)) => format!("{}...", &text[..end]),
        None => text.to_string(),
    }
}

/// Every shard reports errors the same way: one JSON object on stderr.
fn fail(code: i32, failure: &Failure) -> ! {
    let mut err = json!({"tool": NAME, "error": failure.kind, "message": failure.message});
    if let Some((key, value)) = failure.extra.as_deref() {
        err[*key] = value.clone();
    }
    let _ = writeln!(io::stderr(), "{err}");
    std::process::exit(code)
}
