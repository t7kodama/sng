# sng

**English** | [日本語](README.ja.md)

Run many AI coding agents at once, and watch and control all of them from one terminal.
On the top screen, everything your agents write falls into a black hole. Click a card, and you are in that agent's real terminal.

![The top screen with 20 agents](docs/media/top.png)

- It is made for 20 sessions at a time. Press `space` to start FLOW: the terminals that wait for you open one after another, and each answer takes you to the next
- The agents live in a background server and go on when you close the screen. Run `sng` to get back to them
- After a reboot or a crash, `sng` brings all agents back with their conversations
- No agent waits unnoticed. One that needs a permission or an answer pulses red, sends a notification, and shows its question on its card
- Inside, they are plain terminals; the effects stay on the top screen. You get splits, scrollback, copying, the mouse and input methods
- The falling letters are not decoration but what the agents really wrote. Their brightness and speed follow the amount of output
- It is a single program of about 3 MB, written in Rust, for Linux, macOS and Windows

*The pictures show simulated agents.*

## Install

Download the file for your system from the [latest release](https://github.com/t7kodama/sng/releases/latest), unpack it, and put `sng` (`sng.exe` on Windows) in a folder on your PATH.

| System | File |
|---|---|
| Linux (x64, glibc 2.35 or later) | `sng-linux-x64.tar.gz` |
| macOS (Apple silicon) | `sng-macos-arm64.tar.gz` |
| Windows (x64) | `sng-windows-x64.zip` |

With the [GitHub CLI](https://cli.github.com) you can check that a file is the one that was released:

```sh
gh release verify-asset sng-linux-x64.tar.gz -R t7kodama/sng
```

The programs carry no certificate of Apple or Microsoft, so your system may warn you the first time. If macOS refuses to start it, check the file as above, then run `xattr -d com.apple.quarantine sng`.

On other systems, build it with Rust 1.89 or later:

```sh
cargo install --locked --git https://github.com/t7kodama/sng --tag v0.2.0 sng
```

Install the agents you want to run separately, such as [Claude Code](https://claude.com/claude-code), [Codex](https://github.com/openai/codex) or [Antigravity CLI](https://antigravity.google/docs/overview/?tab=cli). Then run `sng`.

Press `n` on the top screen, and choose an agent and a folder. What you started last is chosen already, and `ctrl+r` lists what came before it.

You can also start agents from the command line:

```sh
sng new -- claude                        # in the current folder
sng new --name api --cwd ~/api -- codex
sng ls
sng kill api
sng stop                                 # ends all agents and the server; the next `sng` resumes them
sng stop --forget                        # ends them for good
```

After an update of `sng` you may have to run `sng stop` once. Running agents end with it and are resumed the next time you open `sng`. If it is necessary, sng tells you when it starts.

## Language

sng speaks English and Japanese. The first of these that says something decides:

1. `lang` in the configuration: `"en"` or `"ja"`. The default, `"auto"`, asks the others
2. The environment: `LC_ALL`, `LC_MESSAGES`, `LANG`. `C` and `POSIX` do not count as a language
3. On macOS and Windows, the display language

It is Japanese if that says Japanese, and English in every other case. In containers and over SSH, `LANG` is often not set; for Japanese, put `lang = "ja"` into the configuration there.

## Working through many sessions

The lower part of the top screen lists the agents that wait for you, the most urgent first: name, task, how long they have been waiting, and what they want.

**FLOW** (`space` on the top screen) takes you through this list from the top.

![FLOW](docs/media/flow.png)

1. The real terminal of the most urgent agent opens. Choose in its dialogs and use its `/` commands as always
2. Once you have answered and it is back at work, the next one opens
3. If nobody else is waiting, FLOW stays for about 4 seconds and returns to the top screen. It opens the next agent as soon as one needs you

| In FLOW | |
|---|---|
| `ctrl+]` | Next, without an answer. A finished agent whose screen you had open for a second or more is settled; all others go to the end of the line |
| `ctrl+b u` / `ctrl+b l` | One back / keep this one for later |
| `ctrl+b f` / `ctrl+b space` | FLOW on or off / top screen, which also ends FLOW |

Agents that are stuck on a question or a permission come first, finished ones after them, and in both groups the one that has waited longest leads.

When the screen changes while you type, your keys must not reach the wrong agent. These rules see to that, and sng tells you whenever it has dropped something:

- It does not switch until you have stopped typing for 0.5 seconds. If the same agent asks again right away, it stays there
- **It does not switch while there is text you have not sent**, however long you think about it. sng reads the input box of Claude Code, Codex and Antigravity CLI from the screen, and shows "✎ not sent yet" in the bar
- It does not switch while you select text, read earlier output, or use another pane of a split (10 seconds)
- Keys, clicks and `ctrl+]` in the first 0.5 seconds of a new screen are dropped until your hands rest
- **If you start typing a sentence into a permission dialog that FLOW has opened, it is dropped.** Otherwise the `enter` at its end would approve the request. Numbers, arrows and single letters such as `y` go through. If the question wants a sentence, type it once more
- Input methods deliver a whole phrase at once. From its length, sng estimates when you began, and drops it if that was before the switch
- It does not open an agent that is on screen in another `sng` window

One case remains: you do not notice the switch, and more than half a second later you type a new text into the input box of a finished agent and press `enter`. Look at the name that lights up in the bar before you type.

Also useful with many agents:

| Top screen | |
|---|---|
| `/` | Find an agent by name, task, folder or message |
| `1`–`99` | Open by number. With ten or more agents, sng waits a moment for a second digit. A digit that comes too late, or an `enter` right after the number, does not reach the terminal |
| `m` / `a` | Mark the selected agent / mark everyone who is free |
| `i` | Send one instruction to everyone marked. The recipients are shown above the input. sng looks at each screen before it types and again before it confirms, leaves out shells, agents that are asking something and agents whose screen it cannot read, and tells you who did not get it |

The effects pause by themselves when the cards run out of room for text, when more than half of the effects would be hidden, or when the CPU is busy. The whole screen then belongs to the cards and the list. In a terminal of 200×55 characters, the effects run with up to about 40 agents. They return when there is room again. To keep them running, set `auto_calm = false`.

`LOAD` at the top is the share of agents at work, `OLDEST` the longest wait. Notifications come at most once in 8 seconds. While you look at FLOW there are none; when you turn to another window, you hear about those who still wait.

To start many at once, use your shell:

```sh
for d in ~/work/*/; do sng new --cwd "$d" -- claude; done
```

## Keys

| Top screen | |
|---|---|
| Click / number / arrows and `enter` | Open the agent's terminal |
| `space` | Start or stop FLOW |
| `n` `x` `r` | New / end / rename |
| `b` | The next one who needs you |
| `f` | Strength of the effects (off → low → high → max) |
| `?` / `q` | All keys / leave; the agents go on |

| In a terminal, after `ctrl+b` | |
|---|---|
| `space`, or click the logo at the top left | Top screen |
| Number `n` `p` `b` `/`, or click the bar | Another agent: by number, next, previous, waiting, find |
| `%` `"` | Split side by side / stacked. Drag the border to resize |
| Arrows `o` `z` | Go to another pane / zoom |
| `pgup`, or the wheel | Scroll back |
| `d` | Leave |
| `ctrl+b` | Send `ctrl+b` itself |

Drag to select; releasing the button copies. A double click selects a word, a triple click a line. Where a program uses the mouse itself, hold `shift`.

## After a stop or a reboot

After `sng stop`, a reboot or a crash, `sng` puts everything back in place.

- What comes back: tabs, splits, folders, names, the agents' conversations, and the options they were started with, such as `--model` or the permission mode. Shells open anew in the same folder
- An agent that you started by typing `claude` or the like into a shell comes back as the command of that name in your PATH. It keeps options such as `--model` and `--tools`, but not those that weaken its protection, such as `--dangerously-skip-permissions`, or load files, such as `--mcp-config`. The same goes for an agent started directly if it has an option that sng does not know
- An agent that ran inside another command than a shell, such as a sandbox or `sudo`, is not started again. sng opens a shell in the same folder and says so. Some cannot be told apart, such as `sandbox-exec` on macOS when used from a shell
- Agents that were interrupted join the waiting list with the reason, for example "stopped in the middle of its work". Go through them with FLOW and tell them to continue
- A prompt on the command line is not repeated, so no work is done twice. Commands that ran in a shell are not run again either
- What you ended yourself (`x`, `sng kill`) stays ended. If an agent ends on its own, it is kept on record for about 20 seconds, because the machine may be shutting down
- Claude Code's conversations are known from hooks, Codex's from its own records in `~/.codex/sessions`, which sng only reads. If several agents share a folder and cannot be told apart, sng does not guess: it opens the agent's list of conversations
- Antigravity CLI goes on with the conversation given by `--conversation` at the start, or else with the latest one in the folder, even if nothing was said in the last session. If several of them share a folder, each starts a new conversation: choose the old one with `/resume`
- If a folder is missing, or the conversation is open somewhere else, the agent is not started, and sng says so. It stays on record and is tried again the next time, until it has failed three times
- The record is a file only you can read (`session.json`). It contains neither environment variables nor commands you ran in a shell

If you do not want this, set `restore = false`.

## Moving from herdr

```sh
sng import herdr --dry-run    # only shows what would move, and how
sng import herdr              # shows it, asks, and moves
```

This recreates your tabs, splits, folders and names from [herdr](https://github.com/herdrdev/herdr), and the agents go on with their conversations. It uses the agents' own means for that, such as `claude --resume`.

- **Run it while herdr is running, in a terminal outside of herdr.** Without herdr's integrations, agents can be recognized only while they run
- The same conversation must not go on in two places, so sng stops herdr after you have confirmed. Agents at work are interrupted; it is better to wait for them
- Not moved: programs running in shells, screen history, and options such as `--model`
- If a conversation cannot be determined, sng opens the latest one, or the list to choose from if the folder has several agents of that kind
- sng only reads herdr's files. To go back, run `sng stop --forget` and then `herdr`. Do not use both at the same time
- For a named session add `--session NAME`; to leave the shells behind, `--agents-only`

## Configuration

[`config.example.toml`](config.example.toml) lists all settings with their defaults. The file goes here:

- Linux and macOS: `~/.config/sng/config.toml`
- Windows: `%APPDATA%\sng\config.toml`

## What the signs mean

| Sign | State | |
|---|---|---|
| `●` | working | At work |
| `▲` | blocked | Waits for your answer |
| `◆` | done | Has finished, and you have not looked yet |
| `○` | idle | Waits for the next instruction |
| `■` | shell | A plain terminal without an agent |
| `×` | exited | Has failed, or is a command whose result is still there |

For Claude Code and Codex, sng reads the state from the terminal title and the bottom of the screen, for Antigravity CLI (`agy`) from the bottom of the screen. While `/dot` (OpenAI Dots) is open in Codex, it shows the state of the Dot. It also notices a `claude` you typed into a shell.

Claude Code sessions started by `sng` get hooks for that session through `--settings`, so that sng knows about tools and subagents. **Your own Claude settings are not changed.** To do without, set `claude_hooks = false`.

The "SINGULARITY INDEX" is computed from the number of agents at work and their output. It does not measure intelligence.

## Good to know

- How well it is tested: on Linux with the real Claude Code and Codex, answered by a simulated API. On macOS and Windows with automated tests that run the real program, but hardly by hand yet
- With Antigravity CLI, how sng reads the state and the input box was checked on Linux with the real `agy` 1.6.7 (the answers of the AI were simulated). sng goes by the text on the screen, so with other versions it may miss that `agy` waits for you. The real `agy` has not been tested on macOS and Windows
- **`/dot` in Codex has not been tested with a real Dot.** Codex is still developing it, so sng follows the source of 0.180.0. In panes of less than 80 columns, Codex may leave out the state of the Dot, which then counts as idle. While a Dot is open, all that sng can tell about the coding conversation is that it needs an approval, if Codex says so. Instructions sent with `i` from the top screen go to the Dot, too
- Debian and Ubuntu have a package `sng`, a tool for PNG images, whose command has the same name
- A terminal with 24-bit color is best, such as Windows Terminal, iTerm2, Ghostty, WezTerm or kitty. Others get 256 colors
- With a light background, try `force_dark = true`
- On Windows, some terminals do not pass on `shift+enter`
- On Windows, agents installed with npm (`claude.cmd` and the like) cannot be given every argument: none with `"`, `%` or a line break, and none with `&` `|` `<` `>` `^` but without a blank. Windows would run a part of them as a command, so sng shows an error instead. In `cmd.exe`, such an agent also has to write `.\` in front of commands in its folder, as in `.\gradlew`
- When the pane you are using ends, keys are ignored until your hands rest (0.7 seconds), so that they do not reach another agent
- Commands you start from the dialog, with their arguments and folders, are kept in `launches.json`, next to `session.json`: the last 50, not encrypted. They are sent nowhere, but programs that run as you, such as the agents, can read them. **To keep a command with an API key or the like out of it, start the command with a blank.** For an agent, `session.json` then has only harmless options such as `--model`, and the others do not come back. In the history, `del` removes one and `shift+del` all of them
- There is no support for agents on other machines over SSH, no plugins, and no way for agents to talk to each other

## How it works

```
sng (screen) ──socket── sng server (background) ──PTY── claude / codex / shell …
```

The server owns the PTYs and the terminal emulators (alacritty_terminal), and sends the screen only the lines that have changed. A slow screen skips ahead to the latest state. sng itself talks to nobody outside this machine: on Linux and macOS through a socket in a folder only you can read, on Windows through a loopback connection protected by a token that is new at every start.

The paths of light around the black hole are computed once for each size of the screen. After that, a frame only looks up the pattern of the disk.

## Development

```sh
cargo test                       # includes tests that run the real server in real terminals
cargo clippy --all-targets
cargo build --release --workspace
LANG=en_US.UTF-8 tools/stage.sh demo 7 --size 200x50 --video target/film/demo.mp4 -- wait:8   # films simulated agents; needs ffmpeg
```

The design notes in [`docs/superpowers/specs`](docs/superpowers/specs) and the steps for a test on a real Windows machine in [`docs/windows-test.md`](docs/windows-test.md) are in Japanese.

## Thanks

The set of features, and the clues that tell what Claude Code, Codex and Antigravity CLI are doing, were learned from [herdr](https://github.com/herdrdev/herdr) (Apache-2.0).

## License

[MIT](LICENSE)
