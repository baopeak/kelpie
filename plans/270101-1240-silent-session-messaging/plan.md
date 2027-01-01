# Silent messaging between sessions (target: 0.1.58)

Status: done for Claude Code, Codex and Antigravity (see `docs/architecture.md`, "Delivery"). Not done: a background channel for gemini, omp and devin.

## What the user asked for
- Sessions talk in the background: nothing typed into the input box, no jump to the bottom while reading scrolled up.
- The same for Claude Code, Codex, agy and the other agents, in both directions. agy reported that it had no tool to message Claude Code.
- Fewer and shorter messages (tokens).
- Test thoroughly, then one release. Build, push, deploy and publish were approved for it.

## Causes found
- `deliver_mail()` in `crates/kelpied/src/daemon/sub_rpc.rs` pastes mail into the recipient's prompt and presses Enter. In Claude's fullscreen view that jumps to the bottom.
- `crates/kelpied/src/agents.rs` (`"claude"` and `"codex"` arms) adds Kelpie's MCP server only for those two. agy, gemini, omp and devin get only the `KELPIE_CLI` variable, so they have no `kelpie_message` tool. They could run `"$KELPIE_CLI" sub send`, but the guide text that says so arrives through the MCP server they lack.
- Volume, 14 days of the user's Claude transcripts: 2,064 of the mail entries were automatic idle hints, against 1,829 real messages.

## Tried with the installed CLIs
| Agent | Channel | Result |
| --- | --- | --- |
| Claude 2.1.358 | hook with `asyncRewake`, exit 2, text on stderr | Works: wakes an idle session, also a fresh one (SessionStart). Draft stays, scrolled-up view stays. |
| Codex 0.180.0, shared server | `codex queue --thread <id> --message <text>` | Works: an idle session started a turn in 2.4 s, draft stays. Scrolled-up view not tried. |
| Codex `--no-daemon` | same | Works (5.5 s). |
| agy 1.6.7 | `agentapi send-message [--title] <conversation> <text>` | Works with the address and token from `daemon/cli_*.json` of the session's own process: an idle session started a turn, draft stays. Its MCP server inherits the session's variables, and agy messaged Claude with `kelpie_message`. |

Claude and Codex ran against a local stand-in API. The agy run used the user's real sign-in and hit its quota limit (shown as resetting at 3:32 PM on 2027-01-01).

Notes:
- Claude's changelog: `asyncRewake` appears by 2.1.287; since 2.1.333 wakes stop after 8 in a row (`CLAUDE_CODE_STOP_HOOK_BLOCK_CAP`). Measured: hooks that wait about 1 s count, 2 s do not, so Kelpie answers a hook after 5 s.
- Claude wraps the text as "NOT USER INPUT", which suits mail between sessions.
- Claude's own cross-session messaging works on native Windows from 2.1.234 (named pipe), but only between Claude sessions.
- `codex queue` puts the text in process arguments, readable by other local processes. Open upstream issues: 56914 (dispatch paused after an interruption), 52705 (an active goal starves the queue), 41060 (exec threads).

## Design
1. **Claude:** mail hook on SessionStart, Stop and StopFailure (sub variants of the hook settings) that long-polls the daemon. One waiter per session, a newer one replaces the older. Mail is committed only when handed over.
2. **Codex:** `codex queue` with the session's thread id.
3. **agy, receiving:** `~/.gemini/antigravity-cli/daemon/cli_<n>.json` holds `pid`, `httpPort`, `httpsPort` and `csrfToken`. Next to try: match `pid` to the session's process and pass the address and token to `agentapi`. Never log the token.
4. **agy, sending:** give it the MCP server. Documented places are `~/.gemini/config/mcp_config.json`, `<workspace>/.agents/mcp_config.json` and a plugin; no per-session flag is documented. Allow rule: `mcp(<server>/*)`. Until then, tell it about `KELPIE_CLI sub send` in its first prompt. Whether an MCP server inherits the session's environment is not documented: test it.
5. **gemini, omp, devin:** not researched. omp has `--hook` and `--extension`.
6. **Fallback:** typing, held while there is a draft or the screen shows `(ctrl+end)`.
7. **Tokens:** idle hints become one line without the screen excerpt, once per child until it reports, without letting a lead stall. Shorter header and footer; cap the text and point to `kelpie_read`.

## Then
Unit tests, real-app check, guide and architecture docs, release 0.1.58.

Experiment scripts (temporary folder, may be cleared): `C:\Users\BaoPeakPC\AppData\Local\Temp\claude\s\665978455923\scratchpad\ipc`.
