# HoloShell

**English** | [简体中文](README.zh-CN.md)

> An early project that has had no security audit. It can change and delete files on
> your servers: use it at your own risk, and read the [security notes](SECURITY.md)
> (in Chinese) before using it in production.

An open-source SSH workbench. The core is written in Rust ([russh](https://github.com/Eugeny/russh));
the interface is built on [Tauri 2](https://tauri.app), TypeScript and [xterm.js](https://xtermjs.org).

The interface is in Chinese only for now.

![The workbench: hosts, links, monitoring, terminal, files and processes](docs/screenshots/workbench.png)

![The editor: a remote file with line numbers and syntax colouring](docs/screenshots/editor.png)

![AI tools (HoloLink): the tools set up, how far each server is open to them, and what they did](docs/screenshots/hololink.png)

The servers, addresses and figures in the screenshots are made up for the demonstration.

## Download

Installers are on the [Releases](https://github.com/Li-Yan-01/HoloShell/releases) page, in four kinds:
macOS (Apple Silicon, Intel) and Windows (x64, ARM64). None of them is signed with a developer certificate; each release says how to
open it the first time.

## Features

- **Hosts**: three ways to sign in: password, private key file, ssh-agent
- **Terminal**: SSH terminals and local terminals, in tabs.
  When output arrives faster than the screen can show it, memory use is capped (a backlog of about 4 MB):
  only the latest part is kept and the terminal says how much was skipped. Redirect to a file to keep everything
- **Files**: browsing over SFTP; uploading and downloading single files or whole folders, with progress and
  cancelling; deleting shows how much is inside and asks first (the root and first-level folders cannot be
  deleted); with "目录跟随" (follow directory) on, the list follows the terminal's directory (Linux servers only)
- **Window** (macOS): the red button and ⌘W only hide the app, keeping connections and unsaved edits; click the
  Dock icon to bring it back. ⌘Q quits
- **Editing**: double-click a file to open the editor (line numbers, syntax colouring, find and replace, ⌘S to
  save). UTF-8, GBK and Big5 are supported, and saving keeps the file's encoding, line endings, permissions
  and owner. If the file was changed elsewhere it asks first, and it can back up the original. For text files
  up to 5 MB
- **Search**: finds files by name in the current folder (tick "子目录" to search the whole tree); tick "内容"
  to search file contents as well (much slower). Results appear as they are found, the search can be stopped
  at any time, and clicking a result goes to its folder. It uses `find`, `awk` and `grep` on the server and
  only reads. Files over 10 MB are matched by name only; at most 200 results and 120 seconds
- **Monitoring**: CPU, memory, network, disk and processes (nothing to install on the server; Linux only for now)
- **Network map**: a 2D map or 3D globe drawn in dots, with animations for connections and transfers;
  double-click a node to connect
- **Updates**: when a newer version is out, an update button appears at the top right; a click downloads it,
  checks its signature, puts it in place of the running version and restarts
- **AI tools (HoloLink)**: lets AI coding tools work on the servers in the host list, through an MCP server
  that comes with the app (`holoshell mcp`). Every server is closed to them until you open it, to one of
  three levels: look only, changes after you approve each one, or changes without asking. Everything they
  do is written down, and one button stops all of it. Claude Code, Claude Desktop, Codex, Cursor, Qoder,
  WorkBuddy and DeepSeek Harness are set up from the panel; for Claude Code there is also a plugin that
  brings the server and the skill together. For tools that run commands instead there is a command line
  (`holoshell hosts`, `exec`, `ls`, `cat`, `write`, `upload`, `download`, `monitor`) and a skill that
  teaches a model to use it, installed from the panel for Claude Code, Codex and DeepSeek Harness. A tool
  that finds the app closed starts it, out of the way; this can be turned off in the panel.
  Any other tool that speaks MCP over standard input and output is given this command by hand, with a
  name of its own after `--client` (it is what the activity record calls the tool):

  ```json
  { "mcpServers": { "holoshell": {
      "command": "/Applications/HoloShell.app/Contents/MacOS/holoshell",
      "args": ["mcp", "--client", "my-tool"] } } }
  ```

## Security

How to report a vulnerability, what the program does on a server and what it sends to third parties are in
[SECURITY.md](SECURITY.md) (in Chinese).

- Passwords and key passphrases are stored only in the system keychain
- A host's fingerprint has to be confirmed on the first connection; if it changes, the connection is refused
- `~/.ssh/known_hosts` is read and never modified
- Servers are placed on the map by their address: a public IP is sent to ipwho.is to be looked up; a
  private address is not sent and is drawn where this computer is. When a proxy resolves a domain to a
  placeholder address, the domain is sent to Alibaba's public DNS (dns.alidns.com) to find the real IP
- This computer is placed by its public IP by default: on start the app asks ip.3322.net (with
  [ipip.net](https://www.ipip.net) as a fallback) for the IP and then [ipwho.is](https://ipwhois.io) for the
  coordinates, so these services see your public IP.
  Choosing a fixed city in the status bar stops the lookups for this computer (not those for servers)
- After starting, and every six hours from then on, the app asks GitHub whether there is a newer version. An
  update is downloaded only when its button is clicked, and installed only if it carries this project's signature
- AI tools reach a server only if you opened it to them, and never get its password or key: the app makes
  the connection and hands back the result. What comes back from a server can still mislead an AI tool, so
  open servers that matter only to the "approve each change" level

## Building

You need [Rust](https://rustup.rs) and Node.js 20+, and on macOS the Xcode Command Line Tools.

```bash
npm install
```

```bash
npm run tauri dev
```

To package:

```bash
npm run tauri build
```

For what other systems need to compile it, see [Tauri's prerequisites](https://tauri.app/start/prerequisites/).

How far each platform has been checked:

| Platform | State |
| --- | --- |
| macOS (Apple Silicon) | The platform it is developed and used on |
| macOS (Intel) | Installer builds; not yet run |
| Windows (x64, ARM64) | Installers build; not yet run |
| Linux | Compiles, and the unit and end-to-end tests pass; the interface has not been run, and there is no installer yet |

## Releasing

The installers are built by `.github/workflows/installers.yml`, and none is signed with a developer certificate (the macOS apps carry an ad-hoc signature). When a version tag is
pushed it builds the four installers and publishes them to Releases; run by hand from the Actions page it
only builds, and the installers are attached to that run.

To release a version: set the same version number in `src-tauri/tauri.conf.json`, `package.json` and
`Cargo.toml` and commit, then tag and push. The tag has to be `v` followed by that version, or nothing is built.

```bash
git tag v0.1.0
```

```bash
git push origin v0.1.0
```

A tag with a hyphen (such as `v0.2.0-beta.1`) is published as a pre-release. The release notes start with
`.github/release-notes.md`.

Each release also carries what installed copies update themselves from: the update packages and `latest.json`,
which lists them. The packages are signed with the private key in the repository secret
`TAURI_SIGNING_PRIVATE_KEY`, and the app installs only updates with that signature; without the secret the
workflow fails. If the key is lost, installed copies can no longer be updated and have to be reinstalled by
hand. `npm run tauri build` on your own machine makes no update packages.

## Testing

Unit tests:

```bash
cargo test
```

End-to-end tests (they start a temporary `sshd` on 127.0.0.1 and clean up afterwards):

```bash
scripts/test-openssh.sh
```

Benchmarks for connecting and transferring (through a local proxy that simulates a 50 ms round trip; needs Python 3):

```bash
scripts/bench.sh 50 --release
```

The terminal does not use WebGL rendering: it would take about 70 MB more memory. The land dots on the map
are generated ahead of time by `node scripts/land-dots.mjs`.

## Layout

| Path | Contents |
| --- | --- |
| `crates/core` | SSH, SFTP, monitoring and host storage, independent of the interface |
| `src-tauri` | The Tauri command layer |
| `src` | The interface |

## Configuration files

On macOS they are in `~/Library/Application Support/dev.holoshell.desktop/`:
`hosts.json` (the host list, without passwords) and `known_hosts`. With AI tools in use also
`agents.json` (how far each host is open to them), `agent-audit.jsonl` (what they did) and `agent.json`
(how the app's own `mcp` command reaches the running app; rewritten at every start).

## Not implemented yet

Sound effects, ⌘K quick actions, a tree of host groups, jump hosts, port forwarding, importing
`~/.ssh/config`, and monitoring of macOS and BSD servers.

## License

[MIT](LICENSE). The components it depends on and their licenses are listed in [THIRD-PARTY.md](THIRD-PARTY.md)
(in Chinese).
