# Local memory bridge (experimental)

A text port on this PC that lets a tool, such as an Archipelago client, read and write chosen parts of the running
game's memory, the way such tools use an emulator's process memory. It is **off by default**, listens on `127.0.0.1`
only, and needs a token that is new at every launch. Nothing here changes the game by itself.

Status: the protocol and the socket server are done and tested without the game (`builder/crates/repotests/tests/ctests.rs`,
`builder/crates/repotests/tests/archives_bridge.rs`). It has not been used with a real tool yet, and the game parts a randomizer needs (its code mod,
SKY-92) are not in place yet.

## Turn it on

1. Randomizer page -> **Advanced tools** -> **Archipelago connection**: on. (Or `bridge = 1` in `skywardrecomp.ini`.)
2. **Show connection details** shows the status, the port (default `38660`, change it with `bridge_port`), the code (token) and how many ranges `bridge.txt` allows. The log has both too:
   `[bridge] listening on 127.0.0.1:38660, token ...`.
3. Make `bridge.txt` in the data folder and list what a tool may touch, one range per line, addresses in hex (the end is
   not included), `r` read only, `rw` read and write. `#` starts a comment:

   ```
   # the save flags a tool needs
   r  7002bf9000 7002bfa000
   rw 7002c00000 7002c00400
   ```

   Without the file, or with a line that is wrong, nothing can be read or written. A range must lie inside a loaded game
   module's image; anything else is refused, and an address that is not mapped reads as zeros.
4. Connect to `127.0.0.1:38660` (try `telnet 127.0.0.1 38660` or `nc 127.0.0.1 38660`). One tool at a time: a new
   connection replaces the old one.

## Commands

One line in, one line out. Commands can be in any case. Addresses are hex (`0x` is fine); `READ`'s length is decimal.

| You send | You get |
|---|---|
| (connect) | `SKYBRIDGE 1 <game version>` |
| `AUTH <token>` | `ok`. Nothing else works before it, except `QUIT`. Three wrong tokens close the connection. |
| `STATUS` | `ok proto=1 game=<version> base=<hex> ranges=<n>` (`base` is where the game's main module sits in memory) |
| `RANGES` | `ok <lo>-<hi>:r <lo>-<hi>:rw ...` |
| `READ <addr> <len>` | `ok <hex bytes>` (1 to 1024 bytes inside one range) |
| `WRITE <addr> <hex bytes>` | `ok` (1 to 1024 bytes inside one `rw` range) |
| `PING` | `ok` |
| `QUIT` | `ok bye`, then the connection closes |

Errors are `err <code> <words>` with the code `auth`, `syntax`, `range`, `readonly` or `size`.

## Limits, plainly

- It is served from the input poll, so a tool is not answered while that poll does not run. Reads and writes happen while
  the game runs, so a value can change between two reads: the same as with an emulator's process memory.
- A write can crash the game if it writes something the game does not expect. Only list ranges a tool really needs.
- Experimental: the address of things in the game differs per game version (1.0.0 and 1.0.1); `STATUS` tells which.

Design notes: the shape (one client, newest replaces the old, greeting line, plain text commands, `ok` for each) follows
arkypita's ESP8266 serial bridges for LaserGRBL (`ESP8266-SerialTelnet`, `ESP8266-SerialWebSocket`); the token, the
allow-list and the single-line answers are ours.
