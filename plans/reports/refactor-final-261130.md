# Refactor closing report, 2026-11-30

Branch `refactor/codebase-cleanup`, worktree `D:\Works\Kelpie-worktrees\refactor-plan`. The local refactor is complete at the phase-8 documentation commit; CI, release-machine checks and GUI e2e remain for push / a GUI-capable machine. Nothing was pushed.

## Before and after

Phase-1 baseline evidence is in [refactor-baseline-261129.md](./refactor-baseline-261129.md). Final evidence is in the phase-7 logs and scan reports linked below; phase 8 changes only `AGENTS.md`, CI and documentation.

| Metric | Phase 1 baseline | Final local tree | Note |
| --- | ---: | ---: | --- |
| Cargo warning instances | 8 | 0 | final `cargo build` completed with no compiler warnings |
| `kelpie` tests | 367 passed, 1 failed, 6 ignored | 369 passed, 0 failed, 6 ignored | the baseline failure was the pre-existing timing flake; it passed in the final suite |
| `kelpie-proto` tests | 60 passed, 0 failed, 2 ignored | 68 passed, 0 failed, 2 ignored | new canonical-helper tests included |
| `kelpied` tests | 1,500 passed, 0 failed, 3 ignored | 1,499 passed, 0 failed, 3 ignored | one dead seat-aggregation test was removed with its subject |
| `kelpie-rtc` tests | not in the phase-1 package set | 16 passed, 0 failed | included finally because phase 7 touched the crate manifest |
| Vitest files | 134 passed / 134 total | 135 passed / 135 total | 0 failed |
| Vitest tests | 2,354 passed / 2,354 total | 2,358 passed / 2,358 total | 0 failed |
| Bundle entry gzip | 310.85 KB | 311.70 KB | +0.85 KB; perf gate verdict still `ok` against the committed budget |
| knip listed findings | 89 total: 2 files, 1 dependency, 69 exports, 17 types | 9 total: 2 files, 7 exports | every remaining finding is documented as kept |
| cargo machete | 5 reported dependencies in 3 manifests | 0 | final machete is clean |

Final scan artifacts: [knip final](./refactor-phase7-knip-final.txt), [machete final](./refactor-phase7-machete-final.txt), [initial phase-7 knip](./refactor-phase7-knip.txt) and [initial phase-7 machete](./refactor-phase7-machete.txt).

## Duplicate-pattern counts

Re-measured with the same fixed-string `rg -c` scopes as `plans/reports/refactor-baseline-261129/patterns.txt` (`crates/`, `app/src/`, `app/src-tauri/src/`, `app/phone/src/`).

| Pattern | Baseline | Final |
| --- | ---: | ---: |
| `0x0800_0000` | 30 | 1 |
| `UNIX_EPOCH` | 43 | 37 |
| `fn home()` | 4 | 1 |
| `const sleep` | 8 | 2 |
| `class="overlay"` | 16 | 1 |
| `map_err(\|e\| e.to_string())` | 37 | 17 |
| `type Res<T>` | 4 | 0 |

The remaining `0x0800_0000` is the canonical constant in `kelpie-proto/src/command.rs`; the remaining `class="overlay"` is the shared `Modal` implementation (`image-lightbox.tsx` uses a longer class string and is the documented exception). The other remaining `const sleep` match is not a timing-helper copy: it is the phone state module's `PageSleep` object. The remaining `UNIX_EPOCH` uses are the canonical time/durable code plus places doing explicit `SystemTime` arithmetic rather than asking for the current time.

## Size table, before and after

The comparison uses the phase-1 table's method where possible: non-test lines are counted before the last `#[cfg(test)]` line. That method under-counted files that used `#[cfg(test)]` inside production code, so `daemon.rs` and `chat.rs` did not appear in the baseline top 30 even though their phase-6 seam measurements were larger; those seam measurements are given in parentheses where useful.

| File | Baseline non-test / total | Final non-test / total |
| --- | ---: | ---: |
| `app/src/lib/store.ts` | 2,129 / 2,129 | 234 / 234 |
| `app/src/components/settings/mobile-settings.tsx` | 1,132 / 1,132 | 368 / 368 |
| `app/src/components/hosts-page.tsx` | 903 / 903 | 210 / 210 |
| `crates/kelpied/src/mobile.rs` | 1,481 / 8,818 (phase-6 measurement: 4,126 non-test + 4,692 inline tests) | 2,028 / 2,030 |
| `crates/kelpied/src/daemon.rs` | not in top 30 (phase-6 measurement: 2,942 non-test + 753 inline tests) | 1,416 / 1,418 |
| `crates/kelpied/src/chat.rs` | not in top 30 (phase-6 measurement: 2,342 non-test + 2,343 inline tests) | 2,342 / 2,344 |
| `crates/kelpied/src/files/queue.rs` | 1,853 / 2,498 | 1,853 / 1,855 |
| `crates/kelpied/src/session.rs` | 1,591 / 2,306 | 1,732 / 1,734 |
| `crates/kelpie-screen/src/control.rs` | 1,092 / 1,772 | 1,092 / 1,094 |
| `crates/kelpied/src/subs.rs` | 1,080 / 1,712 | 1,080 / 1,082 |
| `app/src-tauri/src/browser/agent.rs` | 1,562 / 1,751 | 1,562 / 1,751 |
| `crates/kelpied/src/automations.rs` | 1,557 / 1,559 | 1,568 / 1,570 |

The test blocks did not disappear; they moved beside their modules. The largest current file by the same measurement is `crates/kelpied/src/mobile/tests/mod.rs` at 4,673 non-test / 4,693 total lines, followed by `chat.rs` and `chat/tests.rs`.

## Phases and commit ranges

| Phase | Result | Commit range |
| --- | --- | --- |
| 0, Devin gate hook | completed | `5e570e3c` |
| 1, baseline and safety net | completed | `7042ad4f` |
| 2, Rust shared primitives | completed | `8413bdc5..7d32f1d8` |
| 3, Tauri plumbing | completed | `7cb2bcb6..03c44b82` |
| 4, frontend helpers and modal | completed | `cb3a2f07..86617716` |
| 5, store slices | completed | `c3f54bc1..afda2346` |
| 6, oversized-module splits | completed | `69b47790..18240eab` |
| 7, dead code and dependencies | completed | `1d7e441c..d236d370` |
| 8, guard rails and final gate | completed locally; CI and GUI e2e pending | `6026eb51` plus this closing documentation commit |

## Intended behaviour changes

These were deliberate and documented during the refactor; everything else was intended to be behaviour-preserving:

- `external_editor` now uses the canonical `PATH` lookup rule, so a program name that already has an extension is tried exactly first before PATHEXT completion.
- `lib/finish.ts` and `settings/mobile-settings.tsx` now use `i18n.errorText`, so known backend errors can be translated instead of only stripping the `Error: ` prefix.
- Every modal dialog registers with `lib/overlays.ts`, so a browser pane hides while any dialog is open.
- Escape closes only the top-most open modal through one document-level listener, regardless of which element inside the dialog has focus; dialogs that need their own Escape handling opt out explicitly.

## Guard rail added

`AGENTS.md` now lists the canonical shared helpers in "Code Conventions & Common Patterns". `.github/workflows/ci.yml` runs this step immediately after checkout on every OS:

```bash
copies=$(git grep -n -F '0x0800_0000' -- crates app/src-tauri ':(exclude)crates/kelpie-proto/src/command.rs' || true)
# image-lightbox is the one documented overlay that is not a modal dialog.
overlays=$(git grep -n -F 'class="overlay' -- app/src/components ':(exclude)app/src/components/modal.tsx' ':(exclude)app/src/components/image-lightbox.tsx' || true)
if [ -n "$copies" ] || [ -n "$overlays" ]; then
  printf '%s\n' "$copies" "$overlays" | sed '/^$/d'
  echo "Use kelpie_proto::command::CREATE_NO_WINDOW and components/modal.tsx instead of copying them."
  exit 1
fi
```

Local proof: the exact extracted script exited 0 on the clean tree. With one temporary `0x0800_0000` comment in `crates/kelpied/src/main.rs` and one temporary `class="overlay` comment in `app/src/components/palette.tsx`, it exited 1 and printed both offending lines. Both files were restored, the exact script passed again, and no scratch commit was made. PyYAML parsed the workflow successfully.

## Local final gate

Run now:

- `cd app && pnpm install --frozen-lockfile --offline`: passed; lockfile is up to date and passes the supply-chain policy check (311 entries).

Not rerun because phase 8 touches only agent/CI/plan documentation:

- Frontend chain from phase 7: `pnpm typecheck && pnpm test && pnpm i18n:check && pnpm build && pnpm build:phone`, all green: 135/135 files, 2,358/2,358 tests, 3,710 keys used, 4,012 translated, 0 missing, 0 problems. Evidence: `C:\Users\BaoPeakHub\AppData\Local\Temp\p7-frontend-verify.txt`.
- Rust suite from phase 7: `cargo test -p kelpie-proto -p kelpied -p kelpie -p kelpie-rtc --no-fail-fast`, all green: 1,952 passed, 0 failed, 11 ignored. Evidence: `C:\Users\BaoPeakHub\AppData\Local\Temp\p7-final-cargo-test.txt`.
- Final phase-7 `cargo build`: green with 0 compiler warnings. Evidence: `C:\Users\BaoPeakHub\AppData\Local\Temp\p7-final-cargo-build.txt`.
- Bundle gate from phase 7: entry gzip 311.7 KB versus committed baseline 323.6 KB and limit 338.60 KB, verdict `ok`. Evidence: [perf-refactor-p7.json](./perf-refactor-p7.json).

## Deferred checks

Not runnable on this machine and explicitly deferred to CI or a GUI-capable machine:

- `cargo test --workspace`, including `kelpie-stt` (its large native dependency would not fit in the available disk space here).
- release `kelpied bench` / release throughput gate (a release build would not fit in the available disk space here).
- GUI performance metrics.
- The deduplicated GUI/e2e scenarios touched by phases 4-6 (103 entries). Highest priority first:

<details><summary>103 deferred e2e scenarios</summary>

- `scripts/e2e/confirm_dialogs.py`
- `scripts/e2e/phase1.py`
- `scripts/e2e/split_picker.py`
- `scripts/e2e/tabs_panes.py`
- `scripts/e2e/layouts.py`
- `scripts/e2e/mobile.py`
- `scripts/e2e/ssh_hosts.py`
- `scripts/e2e/accounts.py`
- `scripts/e2e/acp_chat.py`
- `scripts/e2e/agent_browser.py`
- `scripts/e2e/agent_resume.py`
- `scripts/e2e/agent_setup.py`
- `scripts/e2e/attention_gui.py`
- `scripts/e2e/auto_continue.py`
- `scripts/e2e/bell_reads_the_reply.py`
- `scripts/e2e/best_of_n.py`
- `scripts/e2e/boot_smoke.py`
- `scripts/e2e/browser.py`
- `scripts/e2e/chat.py`
- `scripts/e2e/chat_first_message.py`
- `scripts/e2e/chat_mode_restore.py`
- `scripts/e2e/chat_parity.py`
- `scripts/e2e/chat_return.py`
- `scripts/e2e/chat_settings_sync.py`
- `scripts/e2e/chat_ui.py`
- `scripts/e2e/checkpoints.py`
- `scripts/e2e/composer.py`
- `scripts/e2e/config_export.py`
- `scripts/e2e/context_cost.py`
- `scripts/e2e/demo_agents.py`
- `scripts/e2e/event_automations.py`
- `scripts/e2e/fake_host_agent.py`
- `scripts/e2e/file_select.py`
- `scripts/e2e/finish.py`
- `scripts/e2e/foreground_window.py`
- `scripts/e2e/git_basics.py`
- `scripts/e2e/grid_session_name.py`
- `scripts/e2e/i18n.py`
- `scripts/e2e/integrations.py`
- `scripts/e2e/link_noise.py`
- `scripts/e2e/linux_shots.py`
- `scripts/e2e/mac_shots.py`
- `scripts/e2e/mascot.py`
- `scripts/e2e/mobile_hosted.py`
- `scripts/e2e/mobile_perf.py`
- `scripts/e2e/mobile_protocol.py`
- `scripts/e2e/mobile_relay.py`
- `scripts/e2e/mobile_resilience.py`
- `scripts/e2e/net_fault_proxy.py`
- `scripts/e2e/new_session_prompt.py`
- `scripts/e2e/notify.py`
- `scripts/e2e/pane_focus_ring.py`
- `scripts/e2e/parity.py`
- `scripts/e2e/phase2.py`
- `scripts/e2e/phase3.py`
- `scripts/e2e/phase4.py`
- `scripts/e2e/phase5.py`
- `scripts/e2e/phone_merge_page.py`
- `scripts/e2e/phone_safari_sim.py`
- `scripts/e2e/phone_support.py`
- `scripts/e2e/phone_tour.py`
- `scripts/e2e/plugins.py`
- `scripts/e2e/processes.py`
- `scripts/e2e/readme_demo.py`
- `scripts/e2e/readme_phone_win.py`
- `scripts/e2e/readme_shots.py`
- `scripts/e2e/remote.py`
- `scripts/e2e/remote_pane_focus.py`
- `scripts/e2e/remote_screen_real.py`
- `scripts/e2e/remote_screen_target.py`
- `scripts/e2e/resources_monitor.py`
- `scripts/e2e/restart.py`
- `scripts/e2e/runs.py`
- `scripts/e2e/screen.py`
- `scripts/e2e/screen_mac.py`
- `scripts/e2e/screen_net.py`
- `scripts/e2e/screen_phone.py`
- `scripts/e2e/screen_relay.py`
- `scripts/e2e/screen_rtc.py`
- `scripts/e2e/screen_support.py`
- `scripts/e2e/scrollback.py`
- `scripts/e2e/session_export.py`
- `scripts/e2e/setup_windows_vm.ps1`
- `scripts/e2e/sftp_files.py`
- `scripts/e2e/sftp_host_to_host.py`
- `scripts/e2e/sidebar_screen_order.py`
- `scripts/e2e/sim_tap.swift`
- `scripts/e2e/smoke.py`
- `scripts/e2e/smoke_support.py`
- `scripts/e2e/spec_panel.py`
- `scripts/e2e/ssh_panes.py`
- `scripts/e2e/stale_worktrees.py`
- `scripts/e2e/stress.py`
- `scripts/e2e/sub_session_nav.py`
- `scripts/e2e/sub_session_tabs.py`
- `scripts/e2e/sub_sessions.py`
- `scripts/e2e/takeover.py`
- `scripts/e2e/takeover_gestures.mjs`
- `scripts/e2e/ui_tour.py`
- `scripts/e2e/updater.py`
- `scripts/e2e/voice.py`
- `scripts/e2e/wd.py`
- `scripts/e2e/window_boot.py`
</details>

## Known leftovers

- `crates/kelpied/src/mobile.rs` is still 2,028 non-test / 2,030 total lines. The seams named in phase 6 were all moved; what remains is the device/store state machine, pairing and rate limiting, server startup and permission rules, with no further marked seam.
- Files still above the approximate 1,500-line guide after re-measurement: `chat.rs` 2,344, `files/queue.rs` 1,855, `session.rs` 1,734, `checkpoints.rs` 1,806, `automations.rs` 1,570 and `src-tauri/browser/agent.rs` 1,751 total lines. Phase 6 deliberately measured rather than splitting these without seams.
- knip's remaining findings are documented false positives or tuple-accessor artifacts: the two browser JavaScript files embedded with `include_str!`, and seven exported Solid signal/store accessor halves.
- The GUI evidence above is still missing; the local completion claim is therefore "completed locally; CI and GUI e2e pending on push", not a full product sign-off.
