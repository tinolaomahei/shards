# shard-pagerun

Run JavaScript in an open browser or Electron window.

## Use it when

- You want to read something from a page that's already open, or click something in it: the text of an element, a value in `localStorage`, the answer to a `fetch` with the page's own cookies.
- You're checking an Electron app or a dev build and want to know what's really on screen.
- You'd otherwise write a throwaway Node script with a WebSocket to talk to the debugging port, or start Playwright for one line.

## Not for

- Starting a browser. It has to be running already, see Input.
- A browser on another computer. It only ever connects to this one.
- Long flows with lots of steps and waiting. Use a browser testing library.
- Pages you don't trust with what you're sending. The script runs as part of the page, so the page can see it.

## Input

A script, as one argument or on stdin. stdin isn't read when there's an argument. stdin is best for anything with several lines, and in Windows PowerShell 5.1, which drops double quotes from arguments. Its pipes turn letters like `é` into `?`, so write those as `\u00e9` there.

The browser has to be Chrome, Edge, an Electron app or another one built on Chromium, started with a debugging port:

- **Chrome and Edge:** `chrome --remote-debugging-port=9222 --user-data-dir=<an empty folder>`. Recent versions ignore the port without a separate `--user-data-dir`.
- **Electron:** `electron . --remote-debugging-port=9222`

Any program on the computer can control a browser that has this port open, so close it when you're finished.

The script runs in the page's top frame, like something typed in the developer tools console:

- Its value is the value of the last expression. Don't use `return` outside a function.
- `await` works at the top level, and if the value is a promise it's awaited.
- `let` and `const` at the top level stay in the page until it reloads, and can be declared again by a later run.
- An object on its own needs brackets around it, `({a: 1})`, or JavaScript reads it as a block.

### Choosing the page

With one page open, that's the one used. Otherwise give `--page`:

1. A page whose id, URL or title is exactly the text, if there is one.
2. If not, the page with the text anywhere in its URL or title, in any mix of upper and lower case.

If that leaves none or several, nothing is run and the error lists them. Two tabs with the same URL can only be told apart by the `id` in that list. Tabs, windows and Electron webviews count as pages. Workers, frames and developer tools windows don't.

## Output

The script's value on stdout, as one line of JSON. It's what `JSON.stringify` gives in the page, so a date is a string and a property that's `undefined` is left out. `undefined`, `NaN` and functions on their own print `null`. An element has nothing in it that JSON can hold, so ask for its `textContent` or `outerHTML`.

Half an emoji, left behind when a string is cut in the wrong place, becomes `U+FFFD`, because many JSON parsers refuse it.

With `--screenshot`, the visible part of the page is also saved as a PNG once the script has finished, replacing any file that's there. Nothing is saved if the script fails. If only the screenshot fails, the script's value is still printed before the error.

Things the page writes to its console aren't shown.

### Exceptions to the core principles

- It uses the network, only on `127.0.0.1` and `::1`. That's the job.
- The answer depends on the page, so the same script can print something different next time.
- The script and its value are held in memory whole. The most it takes from the browser is 512 MB.

## Arguments

| Argument | Meaning |
| --- | --- |
| `<script>` | The JavaScript to run. Left out, it comes from stdin. |
| `--page <text>` | Which page to use. Only needed when more than one is open. |
| `--port <port>` | The debugging port, 1 to 65535. Default 9222. |
| `--screenshot <file>` | Save a PNG of the page after the script runs. The folder has to exist. |
| `--timeout <seconds>` | Give up after this long, screenshot included. 0.01 to 86400, default 30. |
| `--` | Everything after this is not an option, for a script that starts with `-`. |
| `-h`, `--help` | Print the contract to stdout and exit 0. |

In Git Bash, an argument that starts with `/` is turned into a Windows path. Use `--page 3000/orders`, not `--page /orders`.

## Exit codes

| Code | Meaning | stderr |
| --- | --- | --- |
| 0 | Done. Also when the reader downstream closes early (`\| head`). | empty |
| 1 | It didn't work, see below. | `{"tool":"shard-pagerun","error":"exception","message":"...","line":2}` |
| 2 | Bad usage. Nothing run. | `{"tool":"shard-pagerun","error":"usage","message":"..."}` |

| Error | Meaning |
| --- | --- |
| `exception` | The script threw, has a syntax error, gave a promise that was rejected, or its value can't be JSON. `line` is the line of the script, when it's known. |
| `timeout` | Time ran out. A script that never pauses, like an endless loop, is stopped. One that's waiting for something carries on in the page. |
| `no_page`, `ambiguous_page` | No page matches, or several do. `pages` lists the `id`, `title` and `url` of up to 20. |
| `no_browser` | Nothing is listening on the port, or it isn't a browser. |
| `browser` | The browser refused, or the page closed or went somewhere else before the script finished. |
| `bad_input` | The script is empty or isn't UTF-8. |
| `read`, `write` | stdin couldn't be read, or stdout or the screenshot couldn't be written. |

## Examples

With a shop's site open in two tabs:

```sh
$ shard-pagerun --page orders '[...document.querySelectorAll("li")].map(li => li.textContent)'
["Tea","Milk","Bread"]

$ shard-pagerun --page orders 'const r = await fetch("/"); ({status: r.status, type: r.headers.get("content-type")})'
{"status":200,"type":"text/html; charset=utf-8"}

$ printf 'document.querySelector("h1").textContent = "Hello";\ndocument.title\n' | shard-pagerun --page orders --screenshot orders.png
"Orders"

$ printf 'const id = "#save";\ndocument.querySelector(id).click()\n' | shard-pagerun --page orders
{"tool":"shard-pagerun","error":"exception","message":"TypeError: Cannot read properties of null (reading 'click')","line":2}

$ shard-pagerun --page localhost 'document.title'
{"tool":"shard-pagerun","error":"ambiguous_page","message":"2 pages match localhost, use more of the URL or title, or an id","pages":[{"id":"5E1C","title":"Orders","url":"http://localhost:4000/orders"},{"id":"9A07","title":"Shop","url":"http://localhost:4000/"}]}
```

Real ids are longer.

## Pairs with

- `shard-holdfor port 9222`, to wait for a browser you've just started.
- `shard-jpick`, to keep some fields when the value is an object.
