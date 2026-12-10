# Start Kelpie when you sign in

Branch `feat/autostart`, worktree `D:\Works\Kelpie-worktrees\autostart` (from `origin/master`). Decided with the user:
at sign-in Kelpie **opens the app** (which starts/attaches the daemon as usual); no background-only mode (the app has
no tray icon, so a hidden daemon would be invisible). Optional **Start minimized**.

## Native (`app/src-tauri`)
- Dependency: `auto-launch = "=0.6.0"` (0.6.1 is too new). Not the Tauri autostart plugin: its args are fixed at init
  and we need `--minimized` to follow the setting.
- Module `autostart.rs` with commands `autostart_get() -> CmdResult<bool>` (OS truth: `is_enabled`) and
  `autostart_set(enabled: bool, minimized: bool) -> CmdResult<()>`; heavy work in `spawn_blocking`.
  `AutoLaunchBuilder`: app path = `std::env::current_exe()`; args `["--autostart"]` plus `"--minimized"` when asked;
  macOS uses the LaunchAgent mode (supports args); Windows current-user Run key. App name `"Kelpie"` in release and
  `"Kelpie Dev"` in debug builds (`cfg!(debug_assertions)`), so testing a dev build never touches the installed entry.
  Enabling again rewrites the entry (path/args refresh).
- Startup: if `std::env::args()` contains `--minimized`, minimize the main window in `setup` (macOS: to the Dock).
  `--autostart` alone changes nothing else. Unknown args must not break the existing argument handling (check
  single-instance / deep-link / file-open arg parsing in `lib.rs`).
- Register commands in the invoke handler + typed wrappers in `app/src/lib/ipc.ts`.

## App
- Settings → the section holding "When Kelpie closes" (`system-settings.tsx`, id `daemon-on-close`): new rows
  `start-at-login` "Start Kelpie when you sign in" (toggle; its value read from `autostart_get` when the page opens,
  not from stored settings) and `start-minimized` "Start minimized" (stored setting `startMinimized`, default false;
  disabled while autostart is off). Changing either calls `autostart_set(enabled, startMinimized)`. Errors shown
  actionable. Catalog entries in `settings-catalog.ts` with keywords (startup login boot autostart launch windows
  macos minimize). Vietnamese strings.
- At app start (once, after settings load): if `autostart_get()` is true, call `autostart_set(true, startMinimized)`
  so a moved/updated install keeps a correct entry. Failure is logged, not shown.
- Config transfer (`config-transfer.ts`): `startMinimized` travels like other settings if settings are exported
  wholesale; the OS registration does not.
- Docs: `docs/user-guide.md` (+ `.vi.md` if it has the section) mention the option.

## Tests
- Rust unit: the args built for (minimized true/false) and the app name per build; `--minimized` detection helper.
- TS: the settings row logic if it has any non-trivial state (disabled-while-off).
- Real check on Windows with a debug build: enable → `HKCU\Software\Microsoft\Windows\CurrentVersion\Run` has
  `Kelpie Dev` with the dev exe path and args; toggle minimized → args change; disable → value gone; launch the exe
  with `--autostart --minimized` → window starts minimized and the app works. Remove the `Kelpie Dev` value at the end.
  macOS: cannot be checked locally; say so (CI builds it).
