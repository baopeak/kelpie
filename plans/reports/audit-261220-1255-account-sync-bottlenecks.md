# Báo Cáo Kiểm Toán Kiến Trúc & Điểm Nghẽn Đồng Bộ Đa Tài Khoản (Multi-Account Sync & Quota Audit)

- **Dự án**: Kelpie (`D:\Works\Kelpie`)
- **Ngày kiểm toán**: 2026-12-20
- **Phạm vi kiểm toán**: Toàn bộ stack — SolidJS Frontend (`app/src/`), Tauri Native Bridge (`app/src-tauri/src/`), Session Daemon (`crates/kelpied/src/`), Shared Protocol (`crates/kelpie-proto/src/`), bao gồm cả các thay đổi WIP chưa commit hiện tại.
- **Đối tượng**: Hệ thống đăng nhập, lưu trữ/hoán đổi thông tin xác thực, đồng bộ cấu hình, theo dõi usage/cost, và chuyển đổi đa tài khoản cho `claude`, `codex`, `agy`, `omp`, `devin`.

---

## Tóm Tắt Điều Hành (Executive Summary)

Kiến trúc đa tài khoản hiện tại của Kelpie chia 5 agent thành 2 nhóm chiến lược:
1. **Per-session Config Home (`claude`, `codex`, `omp`)**: Mỗi tài khoản phụ nằm ở thư mục riêng (`<data>/accounts/<agent>/<id>` hoặc `~/.omp/profiles/<id>`), truyền vào tiến trình qua `CLAUDE_CONFIG_DIR`, `CODEX_HOME`, `OMP_PROFILE`.
2. **Machine-wide Credential Swap (`agy`, `devin`)**: Dùng chung một store toàn máy (OS Keyring `gemini:antigravity-unified` hoặc `%APPDATA%\devin\credentials.toml` + `config.json`), được Tauri bridge chụp/hoán đổi vào các keyring slot trước khi mở session.

Qua kiểm toán mã nguồn tận gốc trên cả 4 tầng, chúng tôi phát hiện **19 lỗi kiến trúc, điểm nghẽn đồng bộ và race conditions** (trong đó có **7 lỗi mức CRITICAL** gây chết session đang chạy, ghi đè mất vĩnh viễn OAuth token giữa các tài khoản, nhân đôi chi phí làm khóa nhầm Project Budget, làm rơi toàn bộ sub-sessions về Default Account, và làm mất ngữ cảnh hội thoại khi chuyển giữa Chat ↔ Terminal).

### Bảng Tổng Hợp Các Phát Hiện Chính

| Mã | Mức độ | Hạng mục | Tóm tắt lỗi / Điểm nghẽn | Vị trí chính (`file:line`) |
| :--- | :---: | :--- | :--- | :--- |
| **F-01** | **CRITICAL** | 1. Switch Session | `switchSessionAccount` giết chết session `agy`/`devin` rồi gọi `session.set_env_restart`, nhưng daemon `bail!` từ chối và không khôi phục session đã giết. | `app/src/lib/accounts.ts:288,317-335` vs `crates/kelpied/src/daemon/session_rpc.rs:88-105` |
| **F-02** | **CRITICAL** | 1. Mode Switch | `ownEnv(s)` trả về `undefined` cho Default Account (`s.env = {}`), khiến `switchToTerminal`, `reloadChatSession`, `resumeChat`, `restartInBypass` nhảy nhầm sang Active Account mới và làm gãy `--resume`. | `app/src/chat/mode-switch.ts:66,289-294,346,422` |
| **F-03** | **CRITICAL** | 2. CLI & Config | Nút *"Copy MCP servers and settings from Default"* và `seed_account` của Claude bỏ sót 100% User MCP servers (vì MCP nằm ở `~/.claude.json` chứ không phải `settings.json`); bỏ rơi toàn bộ `skills/`, `commands/`, `agents/`, `AGENTS.md` (Codex). | `app/src-tauri/src/accounts.rs:94-110,429-456` vs `app/src-tauri/src/agent_config.rs:79,108,232` |
| **F-04** | **CRITICAL** | 3. Cost & Ledger | `transcript_move` copy `.jsonl` giữ nguyên bản cũ, trong khi cả `usage_ledger.rs` lẫn `usage_report.rs` key theo `PathBuf` vật lý -> **đếm gấp đôi / gấp ba** toàn bộ token & USD, kích hoạt nhầm `budget_hold` khóa dự án. | `app/src-tauri/src/accounts.rs:593-600`, `crates/kelpied/src/usage_ledger.rs:231`, `app/src-tauri/src/usage_report.rs:59` |
| **F-05** | **CRITICAL** | 4. Keyring Race | `with_borrowed_live` chiếm dụng OS Keyring toàn máy tới **30 giây/tài khoản** để chạy `agy usage --json`; nếu tiến trình `agy` / Antigravity IDE nền refresh token đúng lúc đó, slot của Account B bị ghi đè bằng token của Account A (mất vĩnh viễn token B). | `app/src-tauri/src/account_swap.rs:585-654`, `app/src-tauri/src/usage/agy.rs:32,122` |
| **F-06** | **CRITICAL** | 5. Sub-sessions | `sub.spawn`, `session.create` từ session và `run.create` từ session không truyền `env` -> **100% sub-sessions rơi về Default Account**, đâm vào tài khoản cạn quota hoặc chưa login. | `crates/kelpied/src/daemon/sub_rpc.rs:146-158,348-352,1246` |
| **F-07** | **CRITICAL** | 5. Roster / Board | `AgentLimits` đánh dấu rate-limit theo tên `agent` toàn cục (`"claude"`) thay vì `(agent, account)` -> 1 tài khoản hết quota làm tê liệt toàn bộ Roster & Task Board cho agent đó dù các tài khoản khác còn 100%. | `crates/kelpied/src/agent_limits.rs:14-31`, `crates/kelpied/src/daemon/session_rpc.rs:64,556` |
| **F-08** | **HIGH** | 1. Chat & Reload | Chat View bị chặn đổi account; `newChat` bỏ qua `autoPickAccount` & `activateForSession`; `reloadAgentSession` (WIP) không cập nhật `KELPIE_ACCOUNT` làm lệch badge & `LimitBanner`, và nút `Reload CLIs` giết oan các session `claude`/`codex`. | `app/src/lib/accounts.ts:288`, `app/src/chat/mode-switch.ts:145-160`, `app/src/lib/agent-actions.ts:88-107`, `app/src/components/accounts-modal.tsx:31` |
| **F-09** | **HIGH** | 2. Shell & Setup | Shell pane / Floating Terminal trong Kelpie không nhận env của Active Account; trang **Agent Setup** chỉ đọc/ghi Default Account (`~/.claude.json`, `~/.codex`), vô hiệu với tài khoản phụ đang active. | `app/src/lib/store/layout.ts:116`, `app/src/lib/store/floating.ts:14`, `app/src-tauri/src/agent_config.rs:88,129` |
| **F-10** | **HIGH** | 3. Ledger vs Cost | `usage_ledger.rs` (daemon) không quét đĩa mà chỉ bắt event `usage_turn_ended` của session trong Kelpie, bỏ sót 100% OMP, bỏ sót CLI chạy ngoài/Shell pane, bỏ sót Chat chưa sync ID và `agy` không chạy lệnh shell; ngược lại `usage_report.rs` bỏ sót 100% `agy`. | `crates/kelpied/src/usage_ledger.rs:50-56,88`, `crates/kelpied/src/daemon/usage_rpc.rs:49,64`, `app/src-tauri/src/usage_report.rs:43-55` |
| **F-11** | **HIGH** | 3. OMP Usage | `session_usage` phớt lờ tham số `home` đối với OMP (hardcode `~/.omp/agent/sessions`), khiến mọi session OMP tài khoản phụ mất hoàn toàn Context Ring, Tokens và Cost. | `app/src-tauri/src/session_usage.rs:416-423` |
| **F-12** | **HIGH** | 3. Transcript Move | `switchSessionAccount` dùng `session.kill` thô bạo không flush JSONL; switch A → B → A bị kẹt cứng bởi `is_start_of` nếu lệch 1 byte; Codex mất `session_index.jsonl`, subagent rollouts và SQLite `state_*.sqlite` index (`thread/list`); Attached Accounts bị từ chối ngầm. | `app/src/lib/accounts.ts:340`, `app/src-tauri/src/accounts.rs:479,554-601` |
| **F-13** | **HIGH** | 4. OAuth Race | Single-use OAuth refresh token race giữa Tauri (`refresh_claude_token` / `refresh_codex_token`) và tiến trình `claude.exe` / `codex.exe` đang chạy; `compare-before-write` vứt bỏ refresh token mới trong RAM nếu file vừa bị chạm, làm chết phiên đăng nhập. | `app/src-tauri/src/usage/claude.rs:285-343`, `app/src-tauri/src/usage.rs:206-259` |
| **F-14** | **HIGH** | 4. macOS Keychain | Trên macOS, Claude lưu token trong Keychain (`file_backed == false`), khiến `usage/claude.rs` từ chối refresh token hết hạn -> tài khoản phụ kẹt vĩnh viễn ở `"sign-in expired"`. | `app/src-tauri/src/usage/claude.rs:110,129,275-283`, `app/src-tauri/src/accounts.rs:220-235` |
| **F-15** | **HIGH** | 5. Board / Auto | Task Board, Mobile Launch Catalogue, Orchestration Runs, One-shot AI, Side Questions và Automations đều phớt lờ `autoPickAccount`, và daemon không có khả năng swap keyring cho `agy`/`devin`. | `app/src/components/app.tsx:125`, `app/src/components/runs-page.tsx:193`, `app/src/components/settings/automation-settings.tsx:67,82`, `crates/kelpied/src/daemon/automation.rs:462` |
| **F-16** | **HIGH** | 6. Quota Polling | Background poll 5 phút (`UsageMeters`) chỉ fetch active account, bỏ mặc toàn bộ tài khoản phụ khiến `Auto-pick best` bị mù dữ liệu hoặc chọn nhầm tài khoản đã đăng xuất/cạn quota từ cache cũ 12h. | `app/src/components/usage-meter.tsx:541-566`, `app/src/lib/accounts.ts:199-220`, `app/src/lib/quota-cache.ts:8,56-65` |
| **F-17** | **MEDIUM** | 2. Out-of-band | `checkOutOfBandSignIns` chỉ kiểm tra `agy`/`devin`, mù hoàn toàn khi user gõ `claude auth login` / `/login` hoặc `codex login` làm đổi email ngay trong một slot thư mục. | `app/src/lib/accounts.ts:556-561`, `app/src-tauri/src/accounts.rs:384-393` |
| **F-18** | **MEDIUM** | 5. Side Question | `side_question_env` cho phép `params.env` từ active account mới rò rỉ vào side-question của một session cha đang chạy trên Default Account (`parent_spec.env` rỗng). | `crates/kelpied/src/daemon.rs:319-340`, `app/src/components/side-question-dialog.tsx:79` |
| **F-19** | **MEDIUM** | 6. Sequential IPC | `refreshAccountQuotas` chạy tuần tự `for ... await` qua mọi tài khoản (tốn tới `N × 15s..30s` khi mạng chậm hoặc `agy` fallback CLI), và key `warned` của `UsageMeters` thiếu `accountId`. | `app/src/lib/accounts.ts:648-660`, `app/src/components/usage-meter.tsx:556` |

---

## Phân Tích Chi Tiết Từng Hạng Mục

---

### Hạng Mục 1: Lỗi Chuyển Tài Khoản Trên Session Đang Chạy (Terminal & Chat View)

#### [F-01] CRITICAL — `switchSessionAccount` giết chết session `agy` và `devin` rồi đập vào lỗi `bail!` của `Daemon::set_env_restart`, bỏ mặc session chết không khôi phục
- **File & Dòng**:
  - Frontend: `app/src/lib/accounts.ts:286-293` (`switchRefusal`) và `app/src/lib/accounts.ts:312-335` (`switchSessionAccount`).
  - Daemon: `crates/kelpied/src/daemon/session_rpc.rs:88-120` (`Daemon::set_env_restart`).
- **Cơ chế gây lỗi từng bước (Root Cause)**:
  1. `switchRefusal` kiểm tra `if (!isQuotaAccountAgent(s.kind))` (`accounts.ts:287`), nên cho phép cả `claude`, `codex`, `agy`, `devin`. Thậm chí dòng `288` (`if (s.chat && !isSwapAgent(s.kind))`) cố tình **không từ chối** Chat View cho swap agents (`agy` có hỗ trợ Chat View qua ACP `["agy", "acp"]` tại `app/src/lib/agents.ts:28`).
  2. Khi user bấm đổi tài khoản trên `LimitBanner` (`app/src/components/limit-banner.tsx:70,127`) cho session `agy` hoặc `devin`, nhánh `if (isSwapAgent(s.kind))` (`accounts.ts:317-335`) thực thi:
     - Gọi `invoke("account_activate", ...)` để hoán đổi live keyring/credentials toàn máy.
     - Nếu `s.alive`, gọi `await daemon("session.kill", { handle: s.handle })` (`accounts.ts:324`) — **giết chết tiến trình đang chạy**.
     - Gọi tiếp `await daemon("session.set_env_restart", { handle: s.handle, env: { KELPIE_ACCOUNT: target?.id ?? "default" } })` (`accounts.ts:328`).
  3. Tại `crates/kelpied/src/daemon/session_rpc.rs:88-105`, `set_env_restart` từ chối ngay lập tức ở **3 lớp chặn cứng**:
     - Lớp 1 (dòng `89`): `let Entry::Term(session) = self.entry(handle)? else { bail!("only terminal sessions can change account") };` -> Nếu là `agy` ACP Chat View, lỗi nổ ngay tại đây (và `Entry::Chat` không thể `restart` tại chỗ).
     - Lớp 2 (dòng `93-96`):
       ```rust
       match spec.kind.as_str() {
           "claude" => "CLAUDE_CONFIG_DIR",
           "codex" => "CODEX_HOME",
           other => bail!("{other} sessions have no account to switch"),
       }
       ```
       Với `agy` hoặc `devin`, daemon **luôn luôn `bail!("agy sessions have no account to switch")`** (hoặc `"devin sessions..."`)!
     - Lớp 3 (dòng `102-105`): Kể cả có thêm tên biến vào `match`, daemon kiểm tra giá trị phải là `Path::new(dir).is_absolute() && Path::new(dir).is_dir()`, trong khi frontend gửi `KELPIE_ACCOUNT: "default"` hoặc `"acct-id"` (không phải đường dẫn thư mục)!
  4. Khác với nhánh `claude`/`codex` bên dưới có `catch { await store.resumeSession(s.id); }` (`accounts.ts:348-351`), khối `catch` của nhánh `isSwapAgent` (`accounts.ts:331-333`) **chỉ hiện toast báo lỗi và kết thúc**, bỏ mặc session vừa bị `session.kill` nằm chết cứng, còn `spec.env.KELPIE_ACCOUNT` trên daemon vẫn mang giá trị cũ (lệch với live keyring vừa bị `account_activate` đổi sang tài khoản mới!).

#### [F-02] CRITICAL — Mất/lệch `CLAUDE_CONFIG_DIR` / `CODEX_HOME` / `OMP_PROFILE` khi session Default Account chuyển Chat ↔ Terminal hoặc Reload/Resume Chat
- **File & Dòng**:
  - `app/src/chat/mode-switch.ts:66` (`ownEnv`), `289-294` (`doSwitchToTerminal`), `331-355` (`resumeChat`, `replaceChat`), `382` (`restartInBypass`), `395-431` (`reloadChatSession` — WIP).
  - `app/src/lib/accounts.ts:82-90` (`accountEnv`).
- **Cơ chế gây lỗi từng bước (Root Cause)**:
  1. Khi tạo session trên **Default Account**, `accountEnv(kind)` trả về `undefined` (`accounts.ts:89`: `return acct ? homeEnv(kind, acct.dir) : undefined`). Do đó `SessionSpec.env` trên daemon là `{}` (rỗng).
  2. Trong `mode-switch.ts:66`:
     ```ts
     export const ownEnv = (s: SessionInfo) => (Object.keys(s.env ?? {}).length ? s.env : undefined);
     ```
     Hàm này đánh đồng `s.env = {}` (session đang thuộc **Default Account**) với `undefined` ("không có thông tin env, hãy lấy mặc định hiện tại của profile")!
  3. Giả sử user mở Chat session trên Default Account (`s.env = {}`), chat vài lượt (transcript lưu tại `~/.claude/projects/.../<conv>.jsonl` hoặc `~/.codex/sessions/...`), sau đó user chuyển Active Account trong Kelpie sang **Account B**.
  4. Ngay khi user thực hiện một trong các thao tác:
     - **Chuyển Chat → Terminal** (`doSwitchToTerminal`, `mode-switch.ts:289,294`): `launch = store.profileLaunch(c.kind, ...)` lấy `activeAccounts` hiện tại -> `launch.env` trỏ vào **Account B**. Dòng `294` truyền `env: ownEnv(c) ?? launch.env` -> vì `ownEnv(c)` là `undefined`, session Terminal mới bị ép chạy trên **Account B**!
     - **Reload Chat session** (`reloadChatSession` -> `replaceChat`, `mode-switch.ts:346,422`), **Resume Chat sau khi daemon restart** (`resumeChat` -> `replaceChat`, `mode-switch.ts:334`), hoặc **chuyển Claude Chat sang Bypass mode** (`restartInBypass` -> `replaceChat`, `mode-switch.ts:382`): dòng `346` truyền `env: ownEnv(s) ?? store.profileLaunch(s.kind).env` -> bị ép sang **Account B**!
  5. Tiến trình mới chạy trên thư mục cấu hình của **Account B** nhưng lại gọi `--resume <conv>` / `thread/resume <conv>` của cuộc hội thoại chỉ nằm ở `~/.claude` / `~/.codex` (Default).
     - Với **Claude Terminal**: `Daemon::resume_for` (`crates/kelpied/src/daemon.rs:647`) kiểm tra `claude_conversation_saved(id, &spec.env)` trong thư mục Account B -> thấy `false` -> biến `--resume <id>` thành `--session-id <id>`, tạo một cuộc hội thoại **trống rỗng mới tinh** trên Account B trùng UUID cũ, làm biến mất toàn bộ ngữ cảnh trước đó trên màn hình!
     - Với **Codex Chat**: `thread/resume` trả lỗi không tìm thấy thread -> `codex-adapter.ts:375-378` xóa `conversationId = null` và gọi `openThread(null)` tạo thread mới trắng tinh!

#### [F-08] HIGH — Chat View bị chặn đổi account, `newChat` phớt lờ `autoPickAccount` & `activateForSession`, và `reloadAgentSession` (WIP) làm lệch state `KELPIE_ACCOUNT`
- **File & Dòng**:
  - `app/src/lib/accounts.ts:287-288` (`switchRefusal`).
  - `app/src/chat/mode-switch.ts:69-73, 145-160` (`chatEnv`, `newChat`), `292` (`CORE_AGENTS` check).
  - `app/src/lib/agent-actions.ts:88-115` (`reloadAgentSession` — WIP), `app/src/components/accounts-modal.tsx:31-43` (`reloadAllRunning` — WIP).
- **Cơ chế gây lỗi**:
  1. **Chat View không có luồng đổi account**: `switchRefusal` (`accounts.ts:288`) chặn cứng mọi Chat session của `claude`/`codex`, buộc user phải chuyển Chat → Terminal → Switch Account → Switch to Chat. Với `omp`, `switchRefusal` dòng `287` chặn hoàn toàn cả Terminal lẫn Chat vì kiểm tra `!isQuotaAccountAgent(s.kind)` thay vì `!isAccountAgent(s.kind)`. Với `agy` chạy ở Chat View (ACP), nếu user chuyển sang Terminal, dòng `292` (`const resumes = CORE_AGENTS.includes(c.kind)`) làm rơi luôn `agent_session_id` vì `agy` không nằm trong `CORE_AGENTS`.
  2. **`newChat` bỏ qua `autoPickAccount` và `activateForSession`**: Trong khi `startSession` cho Terminal (`app/src/lib/store/layout.ts:116-127`) gọi `resolveAccountForLaunch(kind, opts.account)` và gọi `activateForSession` cho swap agents, thì `newChat` (`mode-switch.ts:69-73, 145-160`) gọi thẳng `store.profileLaunch(kind, { account: opts.home === null ? "default" : opts.account })`. Kết quả: bật **Auto-pick best** hoàn toàn vô tác dụng khi mở phiên Chat mới; và mở `agy` Chat với `opts.account` chỉ gắn biến môi trường `KELPIE_ACCOUNT` mà không hề swap OS Keyring!
  3. **`reloadAgentSession` (WIP) làm lệch siêu dữ liệu `KELPIE_ACCOUNT` và giết nhầm tiến trình**:
     - Khi user đổi account cho `agy`/`devin` rồi bấm toast `"Reload (n)"` (`accounts.ts:251`) hoặc nút `"Reload CLIs (n)"` trong `AccountsModal` (`accounts-modal.tsx:31`), `reloadAgentSession` kill tiến trình rồi gọi `store.resumeSession(s.id)` (`session.restart`) hoặc `reloadChatSession`.
     - Tiến trình `agy`/`devin` mới đọc credential mới từ live store, nhưng **`SessionSpec.env.KELPIE_ACCOUNT` trên daemon không hề được cập nhật** (thậm chí `Daemon::update_spec` tại `session_rpc.rs:455-478` không hỗ trợ sửa `spec.env`). Do đó `sessionAccount(s)` (`accounts.ts:95`), bộ đếm `{n} running` (`account-settings.tsx:104`), và `LimitBanner` (`limit-banner.tsx:54`) đều hiển thị sai tài khoản mà session đang thực sự dùng.
     - Hơn nữa, nút `"Reload CLIs ({n})"` trên `AccountsModal` (`accounts-modal.tsx:31`) lấy tất cả `s.alive && canReloadAgent(s)` của **mọi agent** (gồm cả `claude`, `codex`, `omp`). Bấm nút này sẽ kill và restart toàn bộ phiên Claude/Codex đang chạy dù chúng dùng per-session env (không hề nhận active account mới, và nếu là Default Chat còn dính ngay lỗi **F-02**!).

---

### Hạng Mục 2: Đứt Gãy Đồng Bộ Với CLI Gốc Bên Ngoài Kelpie Và Trong Shell Pane

#### [F-09] HIGH — Bất đối xứng môi trường giữa Agent Pane, Shell Pane trong Kelpie và Terminal/IDE bên ngoài; Trang Agent Setup mù đa tài khoản
- **File & Dòng**:
  - `app/src/lib/accounts.ts:237-268` (`setActiveAccount`), `app/src/lib/store/layout.ts:116-135` (`startSession`), `app/src/lib/store/floating.ts:12-20` (`newFloating`).
  - `app/src-tauri/src/agent_config.rs:76-140` (`Roots::from_vars`, `Ctx::from_env`).
- **Cơ chế gây lỗi**:
  1. **Khi đổi Active Account trong Kelpie (`setActiveAccount`)**:
     - **`claude`, `codex`, `omp`**: Chỉ cập nhật con trỏ `settings.activeAccounts` trong `app-state.json`. Khi user mở một **Shell Pane** ngay trong Kelpie (`kind === "shell"`) hoặc mở **Floating Terminal**, `accountEnv("shell")` trả về `undefined` — Kelpie **không tiêm** `CLAUDE_CONFIG_DIR`, `CODEX_HOME`, `OMP_PROFILE` của các active accounts vào môi trường shell. Do đó, gõ `claude`, `codex`, `omp` trong Shell Pane của Kelpie hay trong Windows Terminal / VS Code bên ngoài đều **vẫn dính cứng vào tài khoản Default (`~/.claude`, `~/.codex`, `~/.omp`)**.
     - **`agy`, `devin`**: Ghi đè trực tiếp vào OS Keyring (`gemini:antigravity-unified`) và `%APPDATA%\devin\credentials.toml` + `config.json`. Do đó, gõ `agy` hay `devin` trong Shell Pane, Windows Terminal, hay mở Antigravity IDE bên ngoài đều **bị đổi sang tài khoản mới** (nhưng các tiến trình CLI/IDE đang chạy dở giữ token cũ trong RAM cho tới khi đọc/refresh lại keyring, gây xung đột trạng thái ngầm).
  2. **Trang Agent Setup chỉ sửa Default Account**: `Ctx::from_env` (`app/src-tauri/src/agent_config.rs:129-139`) luôn khởi tạo `Roots::from_env()` trỏ cứng về `~/.claude.json`, `~/.claude`, `~/.codex` của tiến trình Tauri. Khi user đang chọn Account B làm active account và mở trang **Agent Setup** của Kelpie để thêm/bật/tắt MCP server, sửa `CLAUDE.md`/`AGENTS.md`, hay xem Skills, toàn bộ thao tác chỉ đọc và ghi trên **Default Account**; các phiên đang chạy trên Account B hoàn toàn không thấy bất kỳ thay đổi nào.

#### [F-03] CRITICAL — `seed_account` và `copy_config_from` bỏ sót 100% User MCP Servers của Claude Code và làm lệch nghiêm trọng Skills, Commands, Hooks, `AGENTS.md`
- **File & Dòng**:
  - `app/src-tauri/src/accounts.rs:94-110` (`seed_account`), `429-456` (`copy_config_from`).
  - `app/src-tauri/src/agent_config.rs:79, 108-109, 232` (`mcp_path_raw`), `app/src-tauri/src/agent_config/guides.rs:64-68, 238-255` (`instructions`, `sources`).
  - `app/src/components/settings/account-settings.tsx:167` (nút Copy tooltip).
  - `crates/kelpied/src/agents.rs:584-589, 648-657` (`claude_status_line`, `chat_with_sub_tools`).
- **Cơ chế gây lỗi từng bước (Root Cause)**:
  1. **Claude Code (`~/.claude` + `~/.claude.json` vs `<data>/accounts/claude/<id>`)**:
     - Ở Default Account, Claude Code lưu User-scope MCP servers tại **`~/.claude.json`** (nằm ở `$HOME/.claude.json`, dưới trường `"mcpServers"` — như chính `agent_config.rs:79,232` đã cài đặt). Khi chạy với `CLAUDE_CONFIG_DIR=<dir>`, Claude Code đọc MCP servers tại **`<dir>/.claude.json`** (`agent_config.rs:108-109`).
     - Thế nhưng cả `seed_account` (`accounts.rs:96-102`) lẫn `copy_config_from` (`accounts.rs:439-447`) chỉ chạy:
       ```rust
       for name in ["settings.json", "CLAUDE.md"] {
           let from = src.join(name); // src = ~/.claude
           ...
       }
       ```
       Nó **không hề đọc `~/.claude.json` để trích xuất `"mcpServers"` ghi sang `<dst>/.claude.json`**! (Lưu ý: không được copy nguyên file `~/.claude.json` vì file đó chứa cả `"oauthAccount"` định danh email/plan của Default Account; phải chỉ trích xuất `"mcpServers"`). Do đó, dù nút bấm trên UI ghi rõ *"Copy MCP servers and settings from Default"*, **100% User MCP servers của Claude Code bị mất sạch trên mọi tài khoản phụ**!
     - Toàn bộ các thành phần cấu hình khác trong `~/.claude/` gồm: `skills/`, `commands/`, `agents/`, `plugins/`, `keybindings.json` cũng bị bỏ qua hoàn toàn (không copy, không junction/symlink). Khi user cài thêm MCP server hoặc skill mới ở Default, tất cả các account phụ bị tụt hậu và thiếu tool/skill.
     - Với `statusLine` hook (`kelpied hook claude-status`): Terminal sessions được daemon truyền `--settings <data>/claude-hooks*.json` (`agents.rs:483,572`), và khi Claude chạy hook này, biến `CLAUDE_CONFIG_DIR` được kế thừa nên `claude_status::run()` (`crates/kelpied/src/claude_status.rs:24-26`) vẫn ghi đúng vào `<data>/claude-limits/<hash>.json` của account phụ. Tuy nhiên: (a) `claude_status_line()` (`agents.rs:584`) chạy trong tiến trình daemon nên đọc `user_display_options` từ `~/.claude/settings.json` của Default thay vì của account phụ; (b) **Chat View (`stream-json`)** dùng `claude-chat-sub*.json` (`agents.rs:653`) không có `statusLine` lẫn `hooks`.
  2. **Codex (`~/.codex` vs `<data>/accounts/codex/<id>`)**:
     - `seed_account` (`accounts.rs:104-108`) và `copy_config_from` (`accounts.rs:448-454`) chỉ copy duy nhất `config.toml` (kèm ép `cli_auth_credentials_store = "file"` — giữ được `[mcp_servers.*]` tại thời điểm bấm copy, nhưng sẽ lệch ngay khi user cài thêm MCP server ở Default sau đó).
     - **Bỏ sót `AGENTS.md`**: User instructions toàn cục của Codex nằm tại `~/.codex/AGENTS.md` (`guides.rs:66`), nhưng bị bỏ quên hoàn toàn trong cả `seed_account` và `copy_config_from` (trong khi Claude có copy `CLAUDE.md` và OMP có copy `agent/AGENTS.md`).
     - **Bỏ sót toàn bộ thư mục phụ trợ**: `~/.codex/skills/`, `~/.codex/prompts/`, `~/.codex/memories/`, `~/.codex/rules/` (execpolicy rules), và `~/.codex/hooks.json` đều mất trắng trên các account phụ của Codex.

#### [F-17] MEDIUM — `checkOutOfBandSignIns` mù hoàn toàn với `claude`, `codex`, `omp`
- **File & Dòng**: `app/src/lib/accounts.ts:556-604`, `app/src-tauri/src/accounts.rs:384-393`.
- **Root Cause**: `checkOutOfBandSignIns` chỉ duyệt `ACCOUNT_AGENTS.filter(isSwapAgent)` vì được thiết kế chỉ để phát hiện thay đổi trên store dùng chung toàn máy của `agy`/`devin`. Tuy nhiên, với `claude` và `codex`, user rất thường gõ `/login`, `claude auth login`, hoặc `codex login` ngay bên trong Terminal pane của một slot (hoặc ngoài terminal trên `~/.claude` / `~/.codex`) bằng một email khác. Vì Kelpie không lưu `last_known_email` cho từng slot `claude`/`codex` và không kiểm tra đối chiếu khi focus cửa sổ:
  - Nhãn `label` của tài khoản trong Kelpie vẫn mang tên/email cũ trong khi token bên trong thư mục đã đổi sang người khác.
  - `CACHE` HTTP quota trong `app/src-tauri/src/usage/claude.rs:51` chỉ key theo `account_key(config_dir)` (hash đường dẫn thư mục) mà không key theo token/email, nên tiếp tục hiển thị quota cũ của tài khoản trước đó cho tới hết TTL.

---

### Hạng Mục 3: Đứt Gãy Đồng Bộ Lịch Sử Hội Thoại (History), Cost/Usage Ledger Và Session Usage

#### [F-10] HIGH — Sự bất đồng bộ kiến trúc giữa `usage_ledger.rs` (Daemon) và `usage_report.rs` (Tauri App)
- **File & Dòng**:
  - Daemon Ledger: `crates/kelpied/src/usage_ledger.rs:50-90, 217-340` và `crates/kelpied/src/daemon/usage_rpc.rs:10-21, 47-76, 128-167`.
  - Tauri Cost Report: `app/src-tauri/src/usage_report.rs:43-85`, `app/src-tauri/src/agent_history.rs:307-334`, `app/src/components/cost-page.tsx:69`.
- **Phân tích tận gốc từng dòng code**:
  1. **`usage_ledger.rs` trong `kelpied` có quét `<data>/accounts/claude/<id>/projects` và `<data>/accounts/codex/<id>/sessions` không?**
     - **KHÔNG QUÉT THƯ MỤC!** `UsageLedger` hoàn toàn không có hàm directory scan nào (không quét cả `~/.claude`, `~/.codex` mặc định lẫn `<data>/accounts/...` khi khởi động hay định kỳ).
     - Thay vào đó, `UsageLedger` chỉ đọc từng file transcript đơn lẻ theo sự kiện khi `Daemon::usage_turn_ended` (`usage_rpc.rs:62`) hoặc `Daemon::usage_read_now` (`usage_rpc.rs:48`) được kích hoạt lúc một session **do `kelpied` quản lý** kết thúc turn.
     - Trong `usage_turn_ended`, hàm `agent_home(&spec.kind, &spec.env)` (`usage_rpc.rs:10-21`) **có** đọc `spec.env.get("CLAUDE_CONFIG_DIR")` và `spec.env.get("CODEX_HOME")` trước khi fallback về `~/.claude` / `~/.codex`. Nhờ vậy, các session `claude`/`codex` chạy trực tiếp qua Agent Pane của Kelpie trên tài khoản phụ *khi đã có `spec.agent_session_id`* vẫn tìm được file trong `<data>/accounts/<agent>/<id>/...`.
  2. **4 điểm mù nghiêm trọng của `usage_ledger.rs` khiến số liệu Status Bar ("Measured by Kelpie") và Project Budget bị thiếu hụt lớn**:
     - **Mù 100% với OMP**: `usage_ledger::usage_agent` (`usage_ledger.rs:50-56`) chỉ match `"claude" | "codex" | "agy"`, trả về `None` cho `"omp"`, và `find_transcript` dòng `88` cũng viết `UsageAgent::Omp => None` (dù `kelpie_proto::usage` đã có bộ parser hoàn chỉnh cho `UsageAgent::Omp`!). Mọi phiên OMP trên mọi tài khoản đều không được ghi nhận vào Status Bar hay Project Budget.
     - **Mù 100% với mọi phiên chạy ngoài Agent Pane**: Bất kỳ lượt chạy `claude`, `codex`, `agy` nào trong Shell Pane / Floating Terminal của Kelpie, hoặc trong Windows Terminal / VS Code / Antigravity IDE bên ngoài đều không kích hoạt `usage_turn_ended` của daemon -> **0 token** trên Status Bar (`Today / Last 7 days`) và không tính vào hạn mức `Budget` của Project, tạo ra độ lệch lớn khi user mở trang `Usage & cost` (`CostPage`).
     - **Mù với Chat sessions chưa được cửa sổ Desktop đồng bộ `agent_session_id`**: Trong `crates/kelpied/src/chat/turns.rs:43-70` và `chat.rs`, daemon học `conv.thread` (Codex) và `conv.session` (ACP) từ stdout của agent nhưng **không bao giờ cập nhật `self.spec.lock().agent_session_id`** (và với Claude `stream-json` còn không parse `session_id` từ `system/init` ở daemon). `spec.agent_session_id` chỉ được cập nhật khi cửa sổ Desktop đang mở và gọi `session.update`. Nếu phiên Codex/Agy Chat mới chạy khi cửa sổ đóng (qua Mobile hoặc sub-session mail), `spec.agent_session_id` là `None` hoặc `"latest"` -> `usage_turn_ended` bỏ qua hoàn toàn!
     - **Mù với Terminal `agy` không gọi tool `run_command`**: `agy` không có status hook riêng; `spec.agent_session_id` của `agy` chỉ được gán tình cờ trong `crates/kelpied/src/daemon/gate_rpc.rs:125` khi `agy` gọi lệnh shell kích hoạt `kelpied hook agy-gate` (và bị vô hiệu hóa hoàn toàn khi `gate_hooks::writes_files()` là `false` ở bản dev / isolated `KELPIE_DATA_DIR`). Một phiên `agy` chỉ đọc/sửa file mà không chạy lệnh shell sẽ có `agent_session_id == None` và không bao giờ được `usage_ledger` đếm token!
  3. **Ngược lại, trang `CostPage` (`usage_report.rs`) lại mù 100% với `agy`**:
     - `CostPage` (`cost-page.tsx:69`) gọi `usageReport(tz, accountHomes())` -> `transcript_files(homes)` (`agent_history.rs:307-334`) quét đầy đủ Default + `accountHomes()` cho `Claude`, `Codex`, `Omp`, nhưng enum `agent_history::Agent` **không có `Agy`** (`~/.gemini/antigravity-cli/brain/<id>/.system_generated/logs/transcript.jsonl`), khiến chi phí/token của Antigravity xuất hiện ở daemon ledger nhưng biến mất hoàn toàn trên trang `Usage & cost`! (Ngoài ra `ipc.ts:334,355` khai báo kiểu TS thiếu trường `omp?: string[]` trong tham số `homes`).

#### [F-04] CRITICAL — Nhân đôi / Nhân ba Token & Chi phí (Double-Counting) trên cả Daemon Ledger, Project Budget và Cost Page khi dùng `switchSessionAccount`
- **File & Dòng**:
  - `app/src-tauri/src/accounts.rs:536-604` (`transcript_move`).
  - `crates/kelpied/src/usage_ledger.rs:230-255` (`UsageLedger::read_file`).
  - `app/src-tauri/src/usage_report.rs:51-73` (`build`) & `app/src-tauri/src/session_usage.rs:70` (`FILES`).
  - `app/src-tauri/src/agent_history.rs:682-730` (`scan_history`).
- **Cơ chế gây lỗi từng bước (Root Cause)**:
  1. Giả sử cuộc hội thoại `<id>` chạy trên Account A tiêu tốn **$3.00** (file `A/projects/slug/<id>.jsonl` dài `20 KB`). Cả `UsageLedger` lẫn `usage_report` đã ghi nhận `$3.00` dưới key là đường dẫn vật lý `A/projects/slug/<id>.jsonl`.
  2. User chạm rate limit trên Account A và bấm chuyển sang Account B (`switchSessionAccount`). Hàm `transcript_move` **COPY** nguyên `20 KB` sang `B/projects/slug/<id>.jsonl` (giữ nguyên file cũ ở `A`).
  3. Session tiếp tục chạy thêm 1 turn trên Account B tốn **$0.50** (file ở `B` nay dài `24 KB`, chứa cả `$3.00` lịch sử của A cộng `$0.50` mới của B).
  4. Khi turn kết thúc:
     - Trong **`UsageLedger` (`usage_ledger.rs:231`)**: `key = file.to_string_lossy().into_owned()` là đường dẫn mới ở `B` -> chưa có trong `State.files` -> `advance()` đọc từ **offset 0**, đếm toàn bộ `$3.50` của file `B`, rồi cộng với `$3.00` vẫn đang nằm ở `State.files[A]` (cùng `session: s.id`, cùng `project`)!
     - Trong **`CostPage` (`usage_report.rs:53-73`)**: `transcript_files(homes)` trả về **cả file ở A lẫn file ở B** -> cộng `$3.00 + $3.50 = $6.50`!
  5. **Hậu quả**: Tổng token/chi phí thực tế `$3.50` bị thổi phồng thành **`$6.50`** (nếu switch qua 3 tài khoản A → B → C thì thành **`$9.50`**!). Việc thổi phồng này làm `Daemon::budget_standing` (`usage_rpc.rs:88`) báo vượt ngưỡng 100% (`over`), tự động khóa sub-sessions (`budget_refusal`) và trì hoãn automations/task board oan uổng! Đồng thời, **History Panel** (`agent_history.rs:682`) hiển thị 2 bản ghi trùng `id` ở cả Account A và Account B.

#### [F-11] HIGH — `session_usage` bỏ quên `home` cho OMP khiến mọi tài khoản phụ OMP mất sạch Context Ring và Cost
- **File & Dòng**: `app/src-tauri/src/session_usage.rs:416-423`.
- **Root Cause**:
  ```rust
  let root = match agent {
      Agent::Claude => home_or(home.as_deref(), claude_dir),
      Agent::Codex => home_or(home.as_deref(), codex_dir),
      Agent::Omp => crate::agent_history::omp_sessions_dir(),
  };
  ```
  Trong khi `agent_history.rs:84-87` và `330` ánh xạ OMP profile sang `PathBuf::from(profile).join("agent").join("sessions")`, thì `session_usage.rs:420` lại bỏ qua biến `home` vừa được truyền từ frontend (`sessionHome(s)`), luôn tìm trong `~/.omp/agent/sessions` của Default. Kết quả là `resolve_in` luôn trả về `None` cho mọi phiên OMP chạy trên `OMP_PROFILE`.

#### [F-12] HIGH — Các lỗ hổng dữ liệu trong `transcript_move` và `switchSessionAccount`
- **File & Dòng**: `app/src/lib/accounts.ts:340`, `app/src-tauri/src/accounts.rs:479-480, 483-501, 554-601`.
- **Cơ chế gây lỗi**:
  1. **`session.kill` không flush buffer**: `switchSessionAccount` (`accounts.ts:340`) gọi thẳng `daemon("session.kill", ...)` (trên Windows là `TerminateJobObject` tức thì) thay vì gửi `Ctrl+C` chờ thoát sạch như `mode-switch.ts:50-55, 217-220`. Nếu Claude/Codex đang flush dòng JSONL cuối hoặc giữ buffer, file copy sang Account B sẽ mất lượt cuối hoặc gãy dòng JSON cuối.
  2. **Bẫy `is_start_of` khi chuyển vòng tròn A → B → A**: `transcript_move` (`accounts.rs:578-585`) đòi hỏi file cũ tại đích `A` phải là tiền tố byte-for-byte chính xác (`is_start_of(&dst, &src)`) của file mới tại `B`. Chỉ cần: (a) user vô tình bấm vào bản sao cũ của A đang hiện trên History Panel làm agent ghi thêm 1 dòng `summary`/`ai-title`, hoặc (b) phiên trên B chạy compaction/rewrite làm thay đổi các byte đầu, thì khi chuyển từ B về lại A, `transcript_move` từ chối cứng với thông báo sai: *"That account already has a different conversation with the same id."*
  3. **Thiếu index & sub-threads của Codex**: Với Codex, `transcript_move` chỉ copy duy nhất 1 file `sessions/YYYY/MM/DD/rollout-…-<id>.jsonl`. Nó bỏ sót:
     - `session_index.jsonl` (làm mất tiêu đề hội thoại trên Account B — xem `agent_history.rs:593`).
     - Các file rollout của Codex sub-agents (`collabAgentToolCall` / `spawnAgent` tạo `thread_id` độc lập trong `sessions/YYYY/MM/DD/` chứ không nằm dưới thư mục con `<id>/subagents/` như Claude).
     - Cơ sở dữ liệu SQLite nội bộ của Codex (`state_*.sqlite` trong `CODEX_HOME`), khiến RPC `thread/list` của `codex app-server` trên Account B không liệt kê được thread vừa copy sang nếu chưa chạy thêm turn mới ở TUI.
  4. **Attached Accounts bị từ chối ngầm**: `known_home` (`accounts.rs:479`) đòi hỏi thư mục phải có file `.kelpie-account` (trong khi `account_attach` ở `accounts.rs:140` không tạo marker này), nhưng UI `LimitBanner` (`limit-banner.tsx:57`) vẫn liệt kê Attached Account làm phương án số 1 để bấm Switch, dẫn tới bấm vào mới bị từ chối.

---

### Hạng Mục 4: Race Conditions Nguy Hiểm Về Token Refresh & Keyring Borrowing

#### [F-05] CRITICAL — Global OS Keyring Hijack & Token Clobbering trong `with_borrowed_live` + `usage/agy.rs`
- **File & Dòng**:
  - `app/src-tauri/src/account_swap.rs:585-654` (`with_borrowed_live`).
  - `app/src-tauri/src/usage/agy.rs:32` (`TIMEOUT = 30s`), `117-136` (Tier 2 CLI fallback).
- **Cơ chế gây lỗi từng bước (Root Cause)**:
  ```mermaid
  sequenceDiagram
      participant K as Kelpie (with_borrowed_live)
      participant KR as OS Keyring (gemini:antigravity-unified)
      participant CLI as agy usage --json (Acct B, up to 30s)
      participant IDE as Running agy / Antigravity IDE (Acct A)

      Note over KR: Ban đầu chứa Token A_v1 (của Active Account A)
      K->>KR: 1. prev_live = live.read() (chụp A_v1)
      K->>KR: 2. live.write(target_bytes = B_old)
      K->>CLI: 3. Spawn `agy usage --json` (chạy tới 30s)
      alt Kịch bản A: Nhiễm chéo danh tính
          IDE->>KR: Đọc Keyring khi thực hiện request/refresh
          KR-->>IDE: Trả về B_old (IDE của Account A bị nhiễm sang Account B!)
      else Kịch bản B: Ghi đè phá hủy vĩnh viễn Slot B
          IDE->>KR: Tự refresh OAuth của A -> ghi A_v2 vào Keyring!
          CLI-->>K: `agy usage` kết thúc (hoặc timeout/fail)
          K->>KR: 4. fresh = live.read() -> đọc nhầm A_v2!
          K->>K: 5. Thấy fresh (A_v2) != B_old -> slots.set("acct-b", A_v2)!!
          K->>K: 6. record_identity("acct-b", email_của_A) -> XÓA SẠCH TOKEN B!
          K->>KR: 7. RestoreGuard ghi đè lại A_v1 cũ lên A_v2!
      end
  ```
  - `lock_for("agy")` (`account_swap.rs:598`) chỉ là `parking_lot::Mutex` nội bộ trong tiến trình Tauri, hoàn toàn không khóa được các tiến trình `agy.exe` hay **Antigravity IDE** đang chạy nền.
  - Mỗi khi access token 1 giờ của tài khoản phụ B hết hạn, Tier 1 (`fetch_direct`, `agy.rs:97`) bị bỏ qua và Kelpie rơi xuống Tier 2 (`agy.rs:122`), tráo token của B vào OS Keyring toàn máy (cả `gemini:antigravity-unified`, `gemini:antigravity`, lẫn file mirror `~/.gemini/antigravity-cli/antigravity-oauth-token`) trong suốt thời gian chờ subprocess `agy usage --json` (timeout tới **30 giây**!).
  - Tại dòng `642-648` của `account_swap.rs`, trước khi lưu `fresh` ngược vào slot của `target`, code **không hề kiểm tra xem `live_identity("agy", &fresh)` có còn khớp email của `target` hay không**! Nếu một tiến trình của Account A vừa ghi token `A_v2` vào keyring trong lúc đó, Kelpie sẽ chép đè `A_v2` vào slot của Account B (phá hủy vĩnh viễn đăng nhập của B), rồi lấy `A_v1` cũ ghi đè lên `A_v2`!
  - Ngoài ra, nếu Kelpie bị crash hoặc bị OS đóng cưỡng bức trong cửa sổ 30 giây này, `RestoreGuard::drop` không chạy, để lại OS Keyring mang token của Account B trong khi `live.json` vẫn ghi `owner = Account A`.

#### [F-13] HIGH — Single-Use OAuth Refresh Token Race & Mất Refresh Token Do `compare-before-write` (`claude` & `codex`)
- **File & Dòng**:
  - `app/src-tauri/src/usage/claude.rs:285-343` (`refresh_claude_token`).
  - `app/src-tauri/src/usage.rs:11-12` (comment lỗi thời), `206-259` (`refresh_codex_token`).
- **Cơ chế gây lỗi từng bước (Root Cause)**:
  1. Cả OAuth endpoint của Anthropic (`console.anthropic.com/v1/oauth/token`) lẫn OpenAI (`auth.openai.com/oauth/token`) đều xoay vòng `refresh_token` (Refresh Token Rotation).
  2. `dir_lock` (`claude.rs:53`) và `codex_dir_lock` (`usage.rs:182`) chỉ khóa giữa các thread bên trong Tauri, **không có file lock liên tiến trình** với `claude.exe` hay `codex.exe` đang chạy thực tế.
  3. Khi `access_token` chạm ngưỡng `now_ms + 60_000`, cả background quota poller của Kelpie lẫn tiến trình CLI đang chạy có thể cùng đọc chung một `refresh_token` `R1` và cùng gửi `POST /oauth/token`:
     - Tiến trình gửi sau sẽ bị lỗi `400 invalid_grant`, hoặc nghiêm trọng hơn là kích hoạt cơ chế **Refresh Token Reuse Detection** của OAuth server làm **thu hồi (revoke) toàn bộ family token** (văng đăng nhập của cả phiên CLI đang làm việc!).
     - Nghiêm trọng không kém ở dòng `331` (`claude.rs`) và dòng `246` (`usage.rs`):
       ```rust
       if std::fs::read_to_string(&path).ok().as_deref() == Some(raw.as_str()) {
           // chỉ ghi new_refresh xuống đĩa nếu toàn bộ nội dung file không đổi 1 ký tự nào!
       }
       ```
       Nếu request refresh của **Kelpie** thắng trên OAuth server (vô hiệu hóa `R1` và nhận về `R2` duy nhất hợp lệ), nhưng đúng trong tích tắc HTTP đó tiến trình `claude`/`codex` (hoặc bất kỳ thao tác nào) chạm vào file `.credentials.json` / `auth.json` (ví dụ ghi trường khác hoặc format lại mà vẫn giữ `R1`), phép so sánh chuỗi `== Some(raw.as_str())` trả về `false`! Kelpie **âm thầm vứt bỏ `R2` trong RAM mà không ghi xuống đĩa**, để lại `R1` đã bị server hủy trên đĩa -> lần gọi kế tiếp tài khoản chết cứng ở `"sign-in expired"`!

#### [F-14] HIGH — macOS Keychain Fallback bị kẹt cứng vĩnh viễn ở `"sign-in expired"` cho tài khoản phụ Claude Code
- **File & Dòng**:
  - `app/src-tauri/src/usage/claude.rs:110, 129, 275-283` (`read_oauth`, `usage`).
  - `app/src-tauri/src/accounts.rs:220-235` (`claude_keychain_json`).
- **Root Cause**:
  1. Trên macOS, Claude Code lưu OAuth JSON vào macOS Keychain (`Claude Code-credentials` hoặc `Claude Code-credentials-<8-hex-sha256-of-dir>`) thay vì file `.credentials.json`.
  2. `read_oauth` (`claude.rs:281-282`) đọc từ Keychain nhưng đánh dấu `file_backed = false`.
  3. Tại dòng `110` và `129` của `claude.rs`, điều kiện gọi `refresh_claude_token` kiểm tra cứng `&& creds.file_backed`. Vì không có hàm cập nhật ngược vào macOS Keychain (`security add-generic-password -U ...`), ngay khi `accessToken` của các tài khoản phụ trên macOS hết hạn (và không có phiên TUI nào đang chạy để nuôi `claude-status`), toàn bộ tài khoản phụ trên macOS rơi vào trạng thái `"sign-in expired: run the agent once to refresh it"`, làm tê liệt bảng Quota và `Auto-pick best`.
  4. Ngoài ra, tại `accounts.rs:227`, `sha2::Sha256::digest(dir.to_string_lossy().as_bytes())` băm trực tiếp chuỗi đường dẫn chưa chuẩn hóa trailing slash / symlink (`/var` vs `/private/var`), dễ lệch hash 8 ký tự hex so với chuỗi đường dẫn mà Node.js `fs` trong Claude Code dùng khi tạo Keychain item.

---

### Hạng Mục 5: Đứt Gãy Đồng Bộ Với Sub-sessions, Orchestration Runs, Task Board, Side Questions & Automations

#### [F-06] CRITICAL — Toàn bộ Sub-sessions (`sub.spawn`, `session.create` từ session, `run.create` từ session) bị đánh rơi 100% về Default Account
- **File & Dòng**:
  - `crates/kelpied/src/daemon/sub_rpc.rs:146-158` (`child_params`), `348-352` (`parse_create`), `439-473`, `554-590` (`spawn_child`), `1221-1255` (`run_create_from_session`, `prepare_session_run`).
- **Cơ chế gây lỗi từng bước (Root Cause)**:
  1. Khi một Session Cha đang chạy trên **Account B** (`caller.spec.env` chứa `CLAUDE_CONFIG_DIR` / `CODEX_HOME` / `OMP_PROFILE`) mở một sub-session qua MCP tool `kelpie_spawn` (`sub.spawn`):
  2. `child_params` (`sub_rpc.rs:153`) khởi tạo tham số cho `create_inner`:
     ```rust
     let mut params = json!({
         "kind": plan.agent,
         "cwd": cwd,
         "project_id": caller.project_id,
         "name": name,
         "args": args,
         "prompt": prompt
     });
     ```
     **Trường `"env"` hoàn toàn vắng mặt!**
  3. Daemon không truyền `CLAUDE_CONFIG_DIR` / `CODEX_HOME` / `OMP_PROFILE` từ `caller.spec.env` (khi sub-session cùng loại agent với cha), và cũng không tra cứu `self.mobile.catalogue_agent(&plan.agent)` (khi sub-session khác loại agent với cha, ví dụ cha là Claude mở sub-session Codex).
  4. Tương tự, khi agent trong session gọi `run.create` (`prepare_session_run`, `sub_rpc.rs:1246`), daemon chặn cứng `anyhow::ensure!(task.env.is_empty(), ...)` nhưng không tự bơm account env của cha hay của launch catalogue vào `task.env`!
  5. **Hậu quả**: 100% sub-sessions và session-spawned runs luôn khởi chạy trên **Default Account** (`~/.claude`, `~/.codex`, `~/.omp`). Trong kịch bản phổ biến nhất — Default Account vừa cạn 100% quota nên user chuyển Session Cha sang Account B để làm việc tiếp — mọi sub-session do Session Cha đẻ ra lập tức đập thẳng vào Default Account đang hết quota và chết đứng!

#### [F-07] CRITICAL — `AgentLimits` khóa cứng theo `agent` toàn cục thay vì `(agent, account)`, vô hiệu hóa Roster và Task Board
- **File & Dòng**:
  - `crates/kelpied/src/agent_limits.rs:14-31`.
  - Ghi tại: `crates/kelpied/src/daemon/session_rpc.rs:64` (`chat_limit`) và `556` (`hook`).
  - Đọc tại: `crates/kelpied/src/daemon/sub_rpc.rs:301` (`pick_plain`) -> `crates/kelpied/src/daemon/board_rpc.rs:433, 600`.
- **Cơ chế gây lỗi**:
  - `AgentLimits` chỉ lưu `BTreeMap<String, u64>` với key là `kind` (`"claude"`, `"codex"`, `"agy"`...).
  - Ngay khi 1 session trên Account A chạm usage limit, `self.agent_limits.lock().set("claude", reset_at, now)` đánh dấu toàn bộ `"claude"` bị khóa cho tới `reset_at` (hoặc 1 giờ nếu không parse được giờ reset), và hàm `set` dùng `(*entry).max(until)` không bao giờ cho rút ngắn hay xóa khi user chuyển tài khoản!
  - Khi Task Board hoặc Roster chọn seat cho role `plan`/`implement`/`review`, `pick_plain` thấy `agent_limited_until("claude")` khác `None` liền bỏ qua hoàn toàn Claude Code, dù user đang có Account B, Account C còn 100% quota và đã đổi Active Account sang B!

#### [F-15] HIGH — Task Board, Mobile Launch, Orchestration Runs, One-shot AI & Automations phớt lờ `autoPickAccount` và đứt gãy với Swap Agents
- **File & Dòng**:
  - Launch Catalogue & Task Board: `app/src/components/app.tsx:125`, `app/src/lib/phone-launch.ts:79`, `crates/kelpied/src/daemon/board_rpc.rs:458, 619`.
  - Orchestration Runs & One-shot AI: `app/src/components/runs-page.tsx:193`, `app/src/lib/runs.ts:201, 294`, `app/src/components/git-panel.tsx:110, 285`.
  - Automations: `app/src/components/settings/automation-settings.tsx:66-85, 179-189`, `crates/kelpied/src/daemon/automation.rs:459-475`.
- **Cơ chế gây lỗi**:
  1. **`autoPickAccount` chỉ được nối vào duy nhất 1 cửa ngõ** là `startSession` (`app/src/lib/store/layout.ts:116`)! Toàn bộ các cửa ngõ khởi chạy agent còn lại trong Kelpie đều gọi `store.profileLaunch(kind)` trần mà **không gọi `resolveAccountForLaunch(kind)`**:
     - `buildLaunchCatalogue` (`app.tsx:125`) -> khiến cả **Task Board (`board_dispatch`)** lẫn **Mobile (`create_for_phone`)** chỉ dùng `activeAccount` tĩnh, hoàn toàn phớt lờ `Auto-pick best`!
     - `RunEditor.start` (`runs-page.tsx:193`), `createSpecRun` (`runs.ts:201`), `planTasks` (`runs.ts:294`), AI Commit Message & AI PR Summary (`git-panel.tsx:110,285`), và `newChat` (`mode-switch.ts:70`) đều phớt lờ `Auto-pick best`!
  2. **Daemon hoàn toàn bất lực với Swap Agents (`agy`, `devin`) khi chạy tự động**:
     - Logic hoán đổi keyring/file của `agy` và `devin` (`account_swap.rs`) nằm trong process Tauri (`app/src-tauri`), không nằm trong daemon `kelpied`.
     - Trong **Automations** (`automation-settings.tsx:179`), UI vẫn hiển thị dropdown chọn Account cho `agy` và `devin`! Nhưng: (a) khi mở lại Editor, dòng `67` dùng `envHome(...)` (luôn trả `undefined` cho swap agents) nên dropdown luôn bị reset về `"default"`; (b) `save()` dòng `82` không lấy `profileLaunch.args` nên `devin` mất cờ `--process-model in-process`; (c) khi `kelpied` kích hoạt Automation (`automation.rs:462`), nó chỉ truyền biến `KELPIE_ACCOUNT` vô tác dụng vào `env` mà không hề swap OS Keyring hay `credentials.toml`, khiến Automation thực chất chạy nhầm trên tài khoản nào đang nằm sẵn trên máy lúc đó! (Lỗi tương tự xảy ra khi Task Board hoặc Mobile mở session `agy`/`devin`).

#### [F-18] MEDIUM — Rò rỉ tài khoản trong `side_question_env` khi Session Cha chạy trên Default Account
- **File & Dòng**: `crates/kelpied/src/daemon.rs:319-340` (`side_question_env`), `app/src/components/side-question-dialog.tsx:79`.
- **Root Cause**:
  - Comment của `side_question_env` (`daemon.rs:318`) quy định: *"A side agent of the parent's own kind stays on the parent's account."*
  - Tuy nhiên `side-question-dialog.tsx:79` luôn truyền `env: accountEnv(kind)` (lấy theo `activeAccount` hiện tại).
  - Trong `side_question_env`: bước 1 (dòng `321-326`) chép `CLAUDE_CONFIG_DIR` / `CODEX_HOME` từ `params.env` vào `env`; bước 2 (dòng `328-338`) khi `kind == parent_spec.kind` chỉ ghi đè **nếu `parent_spec.env.get(key)` là `Some`**! Nếu Session Cha đang chạy trên **Default Account** (`parent_spec.env` không có `CLAUDE_CONFIG_DIR`), bước 2 không xóa `CLAUDE_CONFIG_DIR` mà bước 1 vừa chép vào -> side-question chạy lệch sang Active Account mới thay vì giữ Default Account của Session Cha! Ngược lại, khi `kind != parent_spec.kind`, `side-question-dialog.tsx:79` không dùng `resolveAccountForLaunch(kind)` nên bỏ qua `autoPickAccount`.

---

### Hạng Mục 6: Điểm Nghẽn Polling & UI Quota State

#### [F-16] HIGH — Background Poll 5 phút bỏ rơi toàn bộ tài khoản phụ và không xóa cache lỗi, làm `Auto-pick best` bị mù hoặc chọn nhầm tài khoản chết
- **File & Dòng**:
  - `app/src/components/usage-meter.tsx:541-567` (`fetchUsage`, `poll`).
  - `app/src/lib/accounts.ts:199-220` (`bestAccountByQuota`, `resolveAccountForLaunch`), `638-667` (`refreshAccountQuotas`).
  - `app/src/lib/quota-cache.ts:8` (`QUOTA_CACHE_MAX_AGE = 12h`), `56-98` (`cachedRemaining`, `rankAccountsByQuota`).
- **Cơ chế gây lỗi từng bước (Root Cause)**:
  1. Vòng lặp chạy nền 5 phút/lần trong `UsageMeters` (`usage-meter.tsx:544-566`) chỉ gọi `usageFetch` cho **duy nhất 1 tài khoản đang active** của mỗi agent, không bao giờ gọi `refreshAllAccountQuotas()`.
  2. `refreshAccountQuotas` chỉ chạy khi user chủ động mở `AccountsModal`, `Settings → Accounts`, mở popover `CardAccounts`, hoặc sau khi một session đã bị chặn bởi rate limit (`LimitBanner`).
  3. Sự kết hợp với `rankAccountsByQuota` và `QUOTA_CACHE_MAX_AGE = 12 giờ` tạo ra **3 kịch bản chọn sai tài khoản nghiêm trọng cho `Auto-pick best`**:
     - **Kịch bản 1 (Tài khoản phụ chưa từng mở bảng Accounts -> bị xếp chót)**: `rankAccountsByQuota` (`quota-cache.ts:95`) ưu tiên mọi tài khoản có `remaining !== null` đứng trước `remaining === null`. Vì chỉ Active Account được poll nền mỗi 5 phút, Active Account có `remaining = 2%` vẫn được xếp **cao hơn** Tài khoản phụ B đang còn `100%` nhưng chưa có trong cache (`null`)! `resolveAccountForLaunch` tiếp tục nhồi mọi session mới vào tài khoản chỉ còn `2%`!
     - **Kịch bản 2 (Tài khoản phụ đã cạn hoặc đã đăng xuất nhưng cache cũ 12h không bị xóa)**: Trong `accounts.ts:652` và `usage-meter.tsx:547`, code chỉ ghi cache `if (u?.windows?.length) setCachedQuota(...)`. Khi một tài khoản trả về lỗi `"not signed in"` hoặc `"sign-in expired"`, bản ghi cache cũ (ví dụ `90% left` từ vài tiếng trước) **không hề bị xóa khỏi `localStorage`**! Kết quả: `Auto-pick best` liên tục chọn một tài khoản đã bị đăng xuất/hết hạn token, và `LimitBanner` đề xuất nút bấm chính *"Switch to Account B (90% left)"* vào đúng tài khoản đang hỏng!
     - **Kịch bản 3 (Race trên `LimitBanner`)**: Khi `LimitBanner` vừa hiển thị, `onMount` (`limit-banner.tsx:44`) gọi `void refreshAccountQuotas(props.s.kind)` không đồng bộ. Trong lúc chờ fetch (hoặc bị chặn bởi throttle `minGap` 20–30s ở `accounts.ts:641`), nút primary `"Switch to..."` render ngay dựa trên cache cũ rích trong `localStorage`.

#### [F-19] MEDIUM — Nghẽn cổ chai tuần tự `for ... await` trong `refreshAccountQuotas` và lỗi khử trùng toast cảnh báo
- **File & Dòng**: `app/src/lib/accounts.ts:648-660`, `app/src/components/usage-meter.tsx:555-560`.
- **Root Cause**:
  1. **Nghẽn tuần tự**: `refreshAccountQuotas` lặp `for (const item of list) { await usageFetchAccount(...); }`. Mỗi lệnh chờ trọn vẹn round-trip IPC + `spawn_blocking` + mạng HTTP (timeout 15s ở `usage.rs:95`) hoặc subprocess `agy usage --json` (timeout **30s** ở `usage/agy.rs:32`). Với 4–5 tài khoản, khi mạng chập chờn hoặc nhiều slot `agy` hết hạn token 1 giờ cùng lúc, toàn bộ lượt làm mới bị nghẽn tuần tự kéo dài hàng phút thay vì chạy song song cho các request HTTP độc lập (`claude`, `codex`, `devin`, và Tier 1 của `agy`).
  2. **Thiếu `accountId` trong `warned` Set**: Tại `usage-meter.tsx:556`, khóa chống lặp toast `100% limit reached` là `` `${p}:${w.label}:${w.model ?? ""}:${w.resets_at ?? ""}` `` — không chứa `accountKey(p)`. Nếu hai tài khoản có cùng mốc reset (ví dụ reset đầu tuần/ngày cố định), cảnh báo 100% của tài khoản thứ hai bị nuốt mất.

---

## Khuyến Nghị Khắc Phục Kiến Trúc (Architectural Remediation Roadmap)

1. **Sửa đứt gãy Switch & Mode-Switch (F-01, F-02, F-08)**:
   - Cho phép `Daemon::update_spec` hoặc `set_env_restart` cập nhật `KELPIE_ACCOUNT` và restart gọn cho `agy`/`devin` Terminal, đồng thời với Chat View (`claude`, `codex`, `agy` ACP) chuyển luồng `switchSessionAccount` sang cơ chế `transcript_move` + `reloadChatSession`/`replaceChat` truyền `targetEnv` trực tiếp thay vì chặn cứng hoặc gọi `set_env_restart`. Luôn khôi phục (`resumeSession`) trong `catch` nếu bước sau `session.kill` thất bại.
   - Ghi tường minh dấu hiệu tài khoản (hoặc phân biệt `s.env` của Default Account bằng helper `sessionAccountId(s): string | "default"`) để `doSwitchToTerminal` và `replaceChat` truyền `{ account: "default" }` khi session gốc thuộc Default Account, tuyệt đối không dùng `ownEnv(s) ?? profileLaunch.env`.
   - Đưa `resolveAccountForLaunch` và `activateForSession` vào `newChat`, và chỉ cho nút `Reload CLIs` trên `AccountsModal` nhắm tới các swap agents hoặc cập nhật đúng `KELPIE_ACCOUNT` khi reload.

2. **Đồng bộ Config, MCP & Shell/Setup (F-03, F-09, F-17)**:
   - Trong `seed_account` và `copy_config_from`: với Claude, trích xuất object `"mcpServers"` từ `~/.claude.json` merge an toàn vào `<account_dir>/.claude.json` (không chạm vào `"oauthAccount"`), và đồng bộ/junction `skills/`, `commands/`, `agents/`; với Codex, copy `AGENTS.md` và đồng bộ/junction `skills/`, `prompts/`, `rules/`, `hooks.json`.
   - Cho phép `agent_config.rs` (`Agent Setup`) chọn target account (hoặc áp dụng đồng thời cho Active Account / đồng bộ sang tất cả managed accounts), và tùy chọn tiêm active account env vào Shell panes của Kelpie.
   - Bổ sung theo dõi `last_known_email` cho từng slot `claude`/`codex` để phát hiện login ngoài luồng và invalidate quota cache khi email đổi.

3. **Chống Double-Counting & Vá Lỗ Hổng Usage/History (F-04, F-10, F-11, F-12)**:
   - Định danh bản ghi usage trong cả `UsageLedger` và `usage_report` theo khóa logic `(agent, conversation_id)` (hoặc dedupe theo `message.id` / kế thừa byte offset từ file nguồn khi `transcript_move`, hoặc xóa/archive file nguồn sau khi switch thành công để không nhân bản cả History lẫn Cost).
   - Bật `UsageAgent::Omp` trong `crates/kelpied/src/usage_ledger.rs` + `usage_rpc.rs`, sửa `app/src-tauri/src/session_usage.rs:420` dùng `omp_sessions_in_profile` khi `home` có giá trị, bổ sung quét transcript `Agy` vào `usage_report.rs`, và tự ghi `spec.agent_session_id` từ `chat/turns.rs` ngay trong daemon.
   - Gửi tín hiệu dừng lịch sự (`Ctrl+C`) trước `session.kill` trong `switchSessionAccount`, và đồng bộ `session_index.jsonl` cho Codex.

4. **Loại Bỏ Keyring Hijack & OAuth Refresh Race (F-05, F-13, F-14)**:
   - **Tuyệt đối bỏ hoặc siết chặt `with_borrowed_live` cho background poll**: Không bao giờ tráo OS Keyring toàn máy khi `agy_running_count() > 0`! Thay vào đó, thực hiện OAuth token refresh trực tiếp trong bộ nhớ cho `agy` (nếu có `refresh_token` + public client ID của Cloud Code CLI) hoặc chỉ cho phép refresh slot không active khi không có tiến trình `agy`/IDE nào đang chạy, và **bắt buộc đối chiếu `live_identity` khớp với `target` trước khi `slots.set`**.
   - Với `claude` và `codex`: không chủ động xoay single-use `refresh_token` khi đang có tiến trình CLI sống trên cùng `config_dir` (để chính CLI xoay hoặc đọc từ `claude-status`), và khi Kelpie tự xoay cho tài khoản không có CLI chạy thì merge JSON nguyên tử dưới file lock thay vì vứt bỏ `new_refresh` trong RAM. Trên macOS, bổ sung ghi ngược credential mới vào Keychain (`security add-generic-password -U`) sau khi chuẩn hóa `canonicalize` đường dẫn.

5. **Nối Liền Tài Khoản Cho Sub-sessions, Roster, Board & Polling (F-06, F-07, F-15, F-16, F-18, F-19)**:
   - Trong `sub_rpc.rs` (`child_params`, `prepare_session_run`): kế thừa account env của Session Cha khi cùng `kind`, và lấy account env từ `catalogue_agent` khi khác `kind`. Trong `side_question_env`: khi `kind == parent_spec.kind` mà cha thuộc Default, xóa sạch `CLAUDE_CONFIG_DIR`/`CODEX_HOME` từ `params.env`.
   - Đổi khóa của `AgentLimits` từ `agent` sang `(agent, account_key)` (và xóa limit của swap agent khi `account_activate` đổi tài khoản).
   - Nối `resolveAccountForLaunch` vào `buildLaunchCatalogue` (cập nhật lại catalogue mỗi khi quota cache đổi thứ hạng), `runs-page.tsx`, `runs.ts`, `git-panel.tsx`.
   - Trong `UsageMeters`, định kỳ làm mới nhẹ (staggered/parallel với `Promise.allSettled` cho HTTP providers) cho các tài khoản phụ khi `autoPickAccount` bật, và **xóa/đánh dấu invalid ngay trong `quota-cache.ts`** khi `usageFetchAccount` trả về `"not signed in"` hoặc `"sign-in expired"`.
