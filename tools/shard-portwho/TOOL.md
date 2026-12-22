# shard-portwho

Show which program is using a port.

## Use it when

- A server won't start because the port is taken (`EADDRINUSE`) and you need to know what has it.
- You want to check a port is free, or that the server you started is the one answering on it.
- You'd otherwise work out `netstat -ano` and `tasklist`, `lsof -i` or `ss -ltnp`, depending on the system.

## Not for

- Stopping the process. It only looks. Check `process` is what you expect before you stop `pid` yourself.
- Waiting for a port to open. Use `shard-holdfor port`.
- Ports on another computer.
- Listing every open port. Give it the ones you care about.

## Input

Port numbers from 1 to 65535 as arguments. With no arguments, the same one per line on stdin, where blank lines and spaces around a number are skipped. stdin isn't read when there are arguments. All of stdin is read before anything prints.

## Output

JSON Lines on stdout, with the ports in the order given. A port gets one record for each address and process listening on it, sorted by protocol, address and pid:

| Field | Meaning |
| --- | --- |
| `port` | The port. |
| `free` | `false`, because something is listening. |
| `protocol` | `tcp` or `udp`. |
| `address` | The address it listens on. `127.0.0.1` and `::1` can only be reached from this computer. `0.0.0.0` is every IPv4 address. `::` is every IPv6 address, and often every IPv4 one too. |
| `pid` | The process id, or `null` when the owner can't be seen. |
| `process` | The program's file name, like `node`, or `node.exe` on Windows. `null` when it can't be seen. |
| `note` | Only when `pid` or `process` is `null`. Says why. |

A port with nothing listening gets one record, `{"port":3000,"free":true}`. That's an answer and not a failure, so the exit code is 0.

Only programs waiting for others to reach them count. For TCP that's a listening socket, not a connection that happens to use the port. UDP has no listening state, so any open UDP socket without a fixed peer counts. Windows doesn't say whether a UDP socket has a peer, so there every one counts.

A server that shares its port between several workers can have a record for each.

**Seeing the owner.** No admin rights are needed. On Windows every owner is visible. On macOS and Linux only your own processes are, so another person's or the system's gives a record with `pid` and `process` set to `null` and a `note` that says to use `sudo`. The port is still reported as taken.

**Containers.** For a port published by a container, you usually see the program that forwards it, like `com.docker.backend.exe`, and not the one inside. Run inside a container or WSL, it sees only the ports in there.

**Free isn't a promise.** Something can take the port straight after, and Windows sets some ranges aside so that a free port still can't be used (`netsh interface ipv4 show excludedportrange tcp`).

### Exceptions to the core principles

- The answer comes from the system and not from the input, so it can change between runs. The same open ports always give the same output.
- On macOS it runs `/usr/sbin/netstat` and `/usr/sbin/lsof`, which come with the system. On Windows and Linux it runs nothing.

It's read only, and doesn't connect to the port or use the network.

## Arguments

| Argument | Meaning |
| --- | --- |
| `<port>...` | The ports to look up. Left out, they come from stdin. |
| `-h`, `--help` | Print the contract to stdout and exit 0. |

## Exit codes

| Code | Meaning | stderr |
| --- | --- | --- |
| 0 | Done, whether or not the ports are free. Also when stdin has no ports, and when the reader downstream closes early (`\| head`). | empty |
| 1 | A line on stdin isn't a port. Nothing is printed. | `{"tool":"shard-portwho","error":"invalid_port","message":"...","line":2}` |
| 1 | The system couldn't be asked. | `{"tool":"shard-portwho","error":"lookup","message":"..."}` |
| 2 | Bad usage. | `{"tool":"shard-portwho","error":"usage","message":"..."}` |

On exit 1, `error` can also be `read` or `write`, when stdin couldn't be read or stdout couldn't be written.

## Examples

With a server started by `node -e "require('http').createServer().listen(4310, '127.0.0.1')"`, on Windows:

```sh
$ shard-portwho 4310
{"port":4310,"free":false,"protocol":"tcp","address":"127.0.0.1","pid":40388,"process":"node.exe"}

$ shard-portwho 4310 4311
{"port":4310,"free":false,"protocol":"tcp","address":"127.0.0.1","pid":40388,"process":"node.exe"}
{"port":4311,"free":true}

$ printf '4311\nweb\n' | shard-portwho
{"tool":"shard-portwho","error":"invalid_port","message":"a port is a number from 1 to 65535, not 'web'","line":2}
```

On Linux, for a server that belongs to someone else:

```sh
$ shard-portwho 3000
{"port":3000,"free":false,"protocol":"tcp","address":"127.0.0.1","pid":null,"process":null,"note":"the owner can't be seen without admin rights, run it again with sudo"}
```

## Pairs with

- `shard-jpick -r pid`, for just the process ids: `shard-portwho 3000 | shard-jpick -r pid`.
- `shard-holdfor port 3000`, to wait until something is listening first.
