# Báo cáo Thực nghiệm Multi-Session & Kiểm chứng Lỗi Nghẽn Đồng bộ Tài khoản trên Isolated Daemon (`kelpied`)

- **Ngày thực hiện:** 2026-12-20
- **Vai trò:** Live Multi-Session E2E & Daemon Tester
- **Binary kiểm thử:** `D:\Works\.cargo-target\debug\kelpied.exe` (API level `63`, protocol `1`, security `3`, version `0.1.48`)
- **Script harness & raw JSON log:** `%USERPROFILE%\.gemini\antigravity-cli\brain\9d433d2d-e74d-4951-8858-26d770d2a696\scratch\acct-test\run_live_daemon_tests.py` và `live_results.json`

---

## 1. Kỷ luật Cô lập An toàn & Kết quả Tổng quan

Toàn bộ phiên kiểm thử chạy trên một tiến trình `kelpied.exe serve` **cô lập 100%** khỏi môi trường thật của người dùng:
- `KELPIE_ENDPOINT=kelpie-test-acct-sync` (`\\.\pipe\kelpie-test-acct-sync` — tuyệt đối không chạm daemon thật của user đang chạy ở PID `3756` và `19528`).
- `KELPIE_DATA_DIR=<scratch>\tmp-runtime\kelpie-data` (tuyệt đối không chạm `%LOCALAPPDATA%\Kelpie`).
- `KELPIE_E2E=1` và `KELPIE_ACCOUNTS_LIVE_DIR=<scratch>\tmp-runtime\live-creds` (cô lập hoàn toàn credential swap của `agy`/`devin`, không chạm Windows Credential Manager hay `%APPDATA%\devin`).
- `LOCALAPPDATA`, `APPDATA`, `USERPROFILE`, `HOME` đều trỏ vào `<scratch>\tmp-runtime\...`; toàn bộ CLI (`claude`, `codex`, `agy`, `devin`, `omp`) chạy qua mock Node.js shim đặt đầu `PATH` để phản hồi chính xác biến môi trường thực tế bên trong PTY mà không gọi API thật hay đọc `~/.claude`, `~/.codex`.

### Bảng Tổng hợp Kết quả Thực nghiệm (PASS / FAIL)

| Mã | Kịch bản thực nghiệm trên `kelpied` cô lập | Kết quả Hệ thống | Phân loại | Bằng chứng thực nghiệm cốt lõi |
| --- | --- | --- | --- | --- |
| **1A** | Mở song song Session A (`claude` trên `acc1`) & Session B (`claude` trên `acc2`) cùng project | **PASS** | Hoạt động đúng | PTY PID `17924` nhận `CLAUDE_CONFIG_DIR=.../acc1`; PTY PID `19120` nhận `CLAUDE_CONFIG_DIR=.../acc2` độc lập tuyệt đối. |
| **1B** | Mở Shell pane (Session C, `kind: "shell"`) cùng project và gõ `claude` / `codex` | **FAIL (BUG)** | **Desync biến môi trường** | PowerShell PID `25968` có `CLAUDE_CONFIG_DIR=null`, `CODEX_HOME=null`, `OMP_PROFILE=null`, `KELPIE_ACCOUNT=null`; gõ `claude`/`codex` rơi thẳng về `~/.claude` và `~/.codex` mặc định. |
| **2A** | Switch tài khoản trên `agy` terminal session đang chạy (`session.kill` → `session.set_env_restart`) | **FAIL (CRITICAL BUG)** | **Giết chết session & bỏ rơi** | Daemon trả lỗi `{"error":{"message":"agy sessions have no account to switch"}}`. Session #4 bị giết (`alive: false, status: "exited"`), giữ nguyên `env.KELPIE_ACCOUNT="acc1"`, không được resume lại. |
| **2B** | Switch tài khoản trên `devin` / `omp` terminal session đang chạy | **FAIL (CRITICAL BUG)** | **Giết chết session (`devin`) / Từ chối (`omp`)** | Daemon trả lỗi `"devin sessions have no account to switch"` và `"omp sessions have no account to switch"`; cả 2 bị bỏ lại ở `alive: false, status: "exited"`. |
| **2C** | Switch tài khoản trên Chat session (`Entry::Chat`) của `claude` và `agy` (`chat_argv`) | **FAIL (HIGH BUG)** | **UI bypass trên `agy` chat + Daemon chặn cứng** | Daemon trả lỗi `"only terminal sessions can change account"` cho cả `claude` chat lẫn `agy` chat. Đặc biệt `switchRefusal` ở `accounts.ts:299` **không chặn** `agy` chat trên UI nên sẽ giết chết phiên chat rồi mới nổ lỗi RPC. |
| **2D-1** | `session.set_env_restart` hợp lệ trên `claude` terminal (đo latency & có transcript đích) | **PASS (có gián đoạn)** | Hoạt động đúng (hard restart) | Latency đo thực tế trên ConPTY: kill = `53.28 ms`, kill + RPC restart = `100.83 ms`, tổng thời gian gián đoạn tới khi PTY mới sẵn sàng = **`204.75 ms`**, spawn với `--resume <uuid>`. |
| **2D-2** | `session.set_env_restart` trên `claude` & `codex` khi thư mục tài khoản đích **chưa có transcript** | **FAIL (EDGE BUG)** | **Mất ngữ cảnh ngầm / Lỗi resume** | `claude` âm thầm hạ từ `--resume <id>` xuống `--session-id <id>` (tạo hội thoại rỗng mới); ngược lại `codex` không kiểm tra file tồn tại, vẫn ép chạy `codex resume <id>` dẫn tới lỗi CLI khi thiếu rollout file. |
| **3A** | Session cha (`claude` trên `acc2`) gọi `sub.spawn` mở sub-session cùng loại (`claude`) | **FAIL (CRITICAL BUG)** | **Mất sạch tài khoản cha** | Sub-session #11 sinh ra với `spec.env = {}`, `CLAUDE_CONFIG_DIR = null`, rơi về `~/.claude` (Default account)! `child_params` (`sub_rpc.rs:161`) không kế thừa `caller.env`. |
| **3B** | Session cha (`claude` trên `acc2`) gọi `sub.spawn` mở sub-session khác loại (`codex`) | **FAIL (HIGH BUG)** | **Không đồng bộ `activeAccounts`** | Sub-session #12 (`codex`) sinh ra với `spec.env = {}`, `CODEX_HOME = null` vì daemon không có trạng thái `settings.activeAccounts` của UI. |
| **3C** | Tiến trình trong session gọi `session.create` truyền tường minh `env.CLAUDE_CONFIG_DIR` | **PASS (Security) / Blocker** | Khoá bảo mật đúng thiết kế | Daemon từ chối: `"session.create from a program in a session cannot set env"` — nghĩa là agent cũng không thể tự workaround lỗi 3A/3B. |
| **3D** | `session.side_question` cùng loại (`claude`) khi cha ở `acc2` còn UI đang active `acc1` | **PASS** | Hoạt động đúng | Side-question nhận `CLAUDE_CONFIG_DIR = .../acc2` (giữ đúng tài khoản của cha). |
| **3E** | `session.side_question` cùng loại (`claude`) khi cha ở **Default** (`env={}`) còn UI active `acc2` | **FAIL (MEDIUM BUG)** | **Rò rỉ ngược tài khoản UI vào cha Default** | Side-question bị gán nhầm `CLAUDE_CONFIG_DIR = .../acc2` thay vì giữ Default của cha do `side_question_env` (`daemon.rs:365`) không xoá key từ `params.env` khi `parent_spec.env` không có key đó. |
| **4A** | Ghi transcript `.jsonl` hợp lệ vào `accounts/claude/acc2` & `accounts/codex/codex-acc2` rồi gọi `usage.summary` / `usage.get` | **FAIL (HIGH BUG)** | **Không quét đĩa & sai tên RPC** | `usage.summary` / `usage.report` trả `"unknown method"`. `usage.get` trả **`0 tokens` (`projects: {}, agents: {}`)** cho mọi transcript có sẵn trên đĩa chưa qua live turn hook. |
| **4B** | Live turn hook trên `acc2` & trên sub-session con + cấu trúc `usage.get` | **FAIL (HIGH BUG)** | **Gộp chung mọi account + Mất 100% token của sub-session `acc2`** | Cha `acc2` bắn `Stop` hook được cộng `1750 tokens ($0.0115)` nhưng `usage.get` gộp chung vào `agents.claude` (không tách theo account). Sub-session con ghi `10,000 tokens` ở `acc2` bị tính **`0 tokens`** vì lỗi 3A làm `agent_home` tìm nhầm ở `~/.claude`! |
| **5** | Bộ Unit Tests hiện có (Vitest + Cargo) & Kiểm tra WebDriver | **PASS (Tests) / Thiếu `msedgedriver`** | Lỗ hổng test tại ranh giới IPC | **36/36** Vitest tests & **89/89** Rust tests đều PASS vì mock ranh giới IPC. Máy có `tauri-driver.exe` nhưng **thiếu `msedgedriver.exe`**. |
| **6** | Shutdown daemon test & dọn dẹp môi trường tạm | **PASS** | Sạch 100% | `daemon.shutdown {"kill_sessions": true}` → `true`; PID `22320` thoát với `exit_code: 0`; pipe đóng; `tmp-runtime` đã xóa sạch. |

---

## 2. Chi tiết Log Thực nghiệm & Bằng chứng RPC theo Từng Kịch bản

### Kịch bản 1 — Mở song song nhiều session với các tài khoản khác nhau vs Shell Pane Desync

**Thiết lập:**
- **Session A** (`handle: 1`, `kind: "claude"`): `env: {"CLAUDE_CONFIG_DIR": "<temp>/kelpie-data/accounts/claude/acc1"}`
- **Session B** (`handle: 2`, `kind: "claude"`): `env: {"CLAUDE_CONFIG_DIR": "<temp>/kelpie-data/accounts/claude/acc2"}`
- **Session C** (`handle: 3`, `kind: "shell"`): mở cùng `project_id: "proj-1"`, `cwd: "<temp>/sample-project"` (mô phỏng đúng `store.newSession(projectId, "shell")`, trong đó `accountEnv("shell")` tại [accounts.ts](file:///D:/Works/Kelpie/app/src/lib/accounts.ts#L83-L94) trả về `undefined`).

**Kết quả đọc PTY thực tế (`session.read`):**
- **Session A (PID `17924`)** và **Session B (PID `19120`)** chạy song song, cô lập hoàn toàn `CLAUDE_CONFIG_DIR`:
  ```json
  // Session A PTY stdout:
  {
    "agent": "claude",
    "pid": 17924,
    "CLAUDE_CONFIG_DIR": "...\\kelpie-data\\accounts\\claude\\acc1",
    "effective_home": "...\\kelpie-data\\accounts\\claude\\acc1",
    "resume_flag": "--session-id",
    "resume_id": "d9197dbe-c815-4ca1-9a0d-1fdf5f65ed05"
  }
  // Session B PTY stdout:
  {
    "agent": "claude",
    "pid": 19120,
    "CLAUDE_CONFIG_DIR": "...\\kelpie-data\\accounts\\claude\\acc2",
    "effective_home": "...\\kelpie-data\\accounts\\claude\\acc2",
    "resume_flag": "--session-id",
    "resume_id": "c25af9dd-42f8-4656-b09a-3afc1d232052"
  }
  ```
- **Session C (PowerShell Shell pane, PID `25968`)** khi kiểm tra biến môi trường và chạy `claude` / `codex` từ dấu nhắc lệnh:
  ```json
  // Biến môi trường thực tế trong PowerShell của Session C:
  {
    "shell_pid": 25968,
    "CLAUDE_CONFIG_DIR": null,
    "CODEX_HOME": null,
    "OMP_PROFILE": null,
    "KELPIE_ACCOUNT": null
  }
  // Khi user gõ `claude` và `codex` bên trong Session C:
  {
    "agent": "claude",
    "CLAUDE_CONFIG_DIR": null,
    "effective_home": "...\\fake-home\\.claude"
  }
  {
    "agent": "codex",
    "CODEX_HOME": null,
    "effective_home": "...\\fake-home\\.codex"
  }
  ```
- **Kết luận Kịch bản 1:** Bất kỳ người dùng nào chọn tài khoản active `acc2` trong Kelpie nhưng mở một **Shell pane** (hoặc Floating Terminal thường) rồi tự gõ `claude`, `codex`, hoặc `omp` đều bị **rơi ngầm về tài khoản Default (`~/.claude`, `~/.codex`, `~/.omp`)** mà không hề có cảnh báo hay đồng bộ biến môi trường. Thêm vào đó, trên Windows [agents.rs](file:///D:/Works/Kelpie/crates/kelpied/src/agents.rs#L222-L229) mở `pwsh.exe -NoLogo` (không tắt profile), nên mọi ghi đè trong `$PROFILE` của user cũng có thể tự đổi biến môi trường ngoài kiểm soát của Kelpie.

---

### Kịch bản 2 — Tái hiện lỗi thực tế `session.set_env_restart` khi switch tài khoản trên session đang chạy

#### 2A & 2B. Lỗi nghiêm trọng trên `agy`, `devin`, `omp`: Giết chết session đang chạy rồi nổ lỗi RPC, bỏ rơi session ở trạng thái `exited`

Mô phỏng chính xác luồng `switchSessionAccount` tại [accounts.ts](file:///D:/Works/Kelpie/app/src/lib/accounts.ts#L316-L336):
1. Mở session `kind: "agy"` (`handle: 4`, `alive: true`, `env: {"KELPIE_ACCOUNT": "acc1"}`).
2. Gọi `session.kill` `{"handle": 4}` → `{"id": 16, "result": true}`, đợi `alive == false`.
3. Gọi `session.set_env_restart` `{"handle": 4, "env": {"KELPIE_ACCOUNT": "acc2"}}`.

**Request & Response JSON thực tế từ `kelpied`:**
```json
// Request:
{"id": 19, "method": "session.set_env_restart", "params": {"handle": 4, "env": {"KELPIE_ACCOUNT": "acc2"}}}

// Response từ kelpied:
{"id": 19, "error": {"message": "agy sessions have no account to switch"}}

// Trạng thái session #4 trong `session.list` ngay sau đó:
{"handle": 4, "alive": false, "status": "exited", "env": {"KELPIE_ACCOUNT": "acc1"}}
```
Tương tự trên `devin` (`handle: 5`) và `omp` (`handle: 6`):
- `devin`: `{"id": 27, "error": {"message": "devin sessions have no account to switch"}}` → session chết (`alive: false, status: "exited"`, `env: {"KELPIE_ACCOUNT": "devin-acc1"}`).
- `omp`: `{"id": 35, "error": {"message": "omp sessions have no account to switch"}}` → session chết (`alive: false, status: "exited"`, `env: {"OMP_PROFILE": "omp-acc1"}`).

**Nguyên nhân gốc đã chứng minh:**
- Frontend [accounts.ts](file:///D:/Works/Kelpie/app/src/lib/accounts.ts#L316-L336) vừa được mở rộng cho phép `isSwapAgent` (`agy`, `devin`) đổi tài khoản: nó swap credential toàn máy (`account_activate`), **giết tiến trình đang sống (`session.kill`)**, rồi gọi `daemon("session.set_env_restart", { handle, env: { KELPIE_ACCOUNT: ... } })` mà **không có nhánh `catch` gọi `store.resumeSession(s.id)`**.
- Trong khi đó, backend daemon [session_rpc.rs](file:///D:/Works/Kelpie/crates/kelpied/src/daemon/session_rpc.rs#L85-L96) chỉ chấp nhận duy nhất `"claude"` (`CLAUDE_CONFIG_DIR`) và `"codex"` (`CODEX_HOME`), đồng thời kiểm tra `map.keys().all(|k| k == var)`. Kết quả là 100% lần bấm "Switch account" trên session `agy` hoặc `devin` đang chạy đều **giết chết session, làm lệch nhãn `KELPIE_ACCOUNT` (`acc1`) so với live credential (`acc2`), và bỏ rơi session đã chết trên UI**.

#### 2C. Lỗi trên Chat Session (`Entry::Chat`) & Lỗ hổng `switchRefusal` cho `agy` Chat
- Mở `claude` ở chế độ Chat (`handle: 7`, `chat_argv: ["claude", "-p", "--input-format", "stream-json", ...]`, `chat: true`), dừng và gọi `session.set_env_restart`:
  ```json
  {"id": 41, "error": {"message": "only terminal sessions can change account"}}
  ```
- Mở `agy` ở chế độ ACP Chat (`handle: 8`, `chat_argv: ["agy", "acp"]`, `chat: true`), dừng và gọi `session.set_env_restart`:
  ```json
  {"id": 47, "error": {"message": "only terminal sessions can change account"}}
  ```
- **Phát hiện thêm:** Tại [accounts.ts](file:///D:/Works/Kelpie/app/src/lib/accounts.ts#L298-L300), hàm `switchRefusal` viết:
  `if (s.chat && !isSwapAgent(s.kind)) return t("A chat view session cannot change account...");`
  Điều kiện `!isSwapAgent(s.kind)` vô tình **cho phép `agy` ở chế độ Chat vượt qua kiểm tra của UI**, để rồi bị `switchSessionAccount` giết chết và đâm thẳng vào lỗi `"only terminal sessions can change account"` tại dòng đầu tiên của `Daemon::set_env_restart`!

#### 2D. Đo Latency gián đoạn & Hành vi khi thiếu transcript trên `claude` / `codex` Terminal
- **Độ trễ gián đoạn thực tế trên Windows ConPTY (`claude` terminal `acc1` ↔ `acc2`):**
  - Thời gian `session.kill` tới khi `alive == false`: **`53.28 ms`**
  - Thời gian `kill` + hoàn tất RPC `session.set_env_restart`: **`100.83 ms`** (lần chuyển ngược lại: **`104.23 ms`**)
  - Tổng thời gian gián đoạn cho tới khi tiến trình mới in banner khởi chạy lên PTY: **`204.75 ms`**
- **Kiểm tra thư mục đích không tồn tại:**
  - `session.set_env_restart` với `CODEX_HOME` chưa tạo trả về đúng lỗi bảo vệ: `{"id": 67, "error": {"message": "CODEX_HOME must be an existing folder"}}`.
- **Sự bất nhất khi thư mục tài khoản đích CHƯA có file transcript:**
  - **Với `claude`:** Khi chuyển sang `acc2` chưa có `<uuid>.jsonl`, `Daemon::resume_for` ([daemon.rs](file:///D:/Works/Kelpie/crates/kelpied/src/daemon.rs#L599-L607)) thấy `!claude_conversation_saved` nên **âm thầm đổi cờ từ `--resume d9197dbe-...` thành `--session-id d9197dbe-...`** (`transcript_exists: false`). Nếu bước copy transcript bị thiếu hoặc race trước khi Claude kịp flush file, user thấy session khởi động lại nhưng **toàn bộ ngữ cảnh trước đó biến mất không báo lỗi**. Khi có sẵn file `<uuid>.jsonl` (ở `acc1`), daemon truyền đúng `--resume d9197dbe-...` (`transcript_exists: true`).
  - **Với `codex`:** Khi `agent_session_id = "019ab000-0000-7000-8000-000000000001"` nhưng `codex-acc2` chưa có file rollout, `Daemon::resume_for` ([daemon.rs](file:///D:/Works/Kelpie/crates/kelpied/src/daemon.rs#L608)) **không hề gọi `codex_thread_saved`** mà vẫn truyền cứng `codex ... resume 019ab000-0000-7000-8000-000000000001` (`transcript_exists: false`), khiến Codex CLI thật báo lỗi không tìm thấy thread ngay khi mở lại.

---

### Kịch bản 3 — Đồng bộ Tài khoản trên Sub-session (`sub.spawn`) & Side-question (`session.side_question`)

Bật policy `{"agents_control_others": true, "sub_sessions": "allow"}` và mở Session cha `#10` (`kind: "claude"`, `env: {"CLAUDE_CONFIG_DIR": ".../accounts/claude/acc2"}`).

1. **3A — `sub.spawn` cùng loại (`claude` cha trên `acc2` → spawn `claude` con) — FAIL NGHIÊM TRỌNG:**
   - Từ bên trong PTY của Session cha `#10`, chạy `kelpied.exe call sub.spawn '{"agent":"claude","name":"Child Claude","task":"Verify same-agent account inheritance"}'`.
   - Sub-session `#11` (`id: "587a83a5-..."`) được tạo thành công nhưng kiểm tra `session.list` và PTY stdout cho thấy:
     ```json
     "parent_env": { "CLAUDE_CONFIG_DIR": "...\\kelpie-data\\accounts\\claude\\acc2" },
     "child_spec_env": {},
     "child_pty_boot": [{
       "agent": "claude",
       "CLAUDE_CONFIG_DIR": null,
       "effective_home": "...\\fake-home\\.claude"
     }]
     ```
   - **Hệ quả:** Dù session cha đang chạy trên tài khoản phụ `acc2` (ví dụ vì tài khoản Default đã hết sạch quota hoặc chưa đăng nhập!), **100% sub-session con do agent mở qua MCP tool / `kelpied sub spawn` đều bị mất `CLAUDE_CONFIG_DIR` / `CODEX_HOME` và rơi về tài khoản Default**! Nguyên nhân nằm tại hàm `child_params` trong [sub_rpc.rs](file:///D:/Works/Kelpie/crates/kelpied/src/daemon/sub_rpc.rs#L161-L171): JSON tạo session con chỉ có `kind, cwd, project_id, name, args, prompt`, hoàn toàn bỏ quên `env`.
2. **3B — `sub.spawn` khác loại (`claude` cha trên `acc2` → spawn `codex` con) — FAIL:**
   - Sub-session `#12` (`kind: "codex"`) cũng nhận `child_spec_env: {}`, `CODEX_HOME: null`, rơi về `fake-home\.codex` vì daemon `kelpied` không hề lưu hay được đồng bộ bản đồ `settings.activeAccounts` từ frontend (`state.json`).
3. **3C — Tiến trình con gọi `session.create` kèm `env` từ bên trong session:**
   - Kết quả thực tế: `stderr: "Error: session.create: session.create from a program in a session cannot set \`env\`"` ([sub_rpc.rs](file:///D:/Works/Kelpie/crates/kelpied/src/daemon/sub_rpc.rs#L475)). Rào chắn bảo mật này là đúng để ngăn agent tự ý chèn `PATH`/`LD_PRELOAD`, nhưng khi kết hợp với lỗi 3A/3B nó khiến sub-session không có bất kỳ cách nào chạy trên tài khoản phụ.
4. **3D & 3E — `session.side_question` (Đúng chiều `acc2`, nhưng RÒ RỈ NGƯỢC chiều `Default`):**
   - **3D (Cha ở `acc2`, UI truyền `env` của `acc1`):** Side-question nhận đúng `CLAUDE_CONFIG_DIR = .../acc2` (PASS).
   - **3E (Cha ở `Default` `env={}`, nhưng UI đã đổi active account sang `acc2`):** Khi UI mở side-question ([side-question-dialog.tsx](file:///D:/Works/Kelpie/app/src/components/side-question-dialog.tsx#L79)), UI luôn truyền `env: accountEnv(kind)` = `{"CLAUDE_CONFIG_DIR": ".../acc2"}`. Tại [daemon.rs](file:///D:/Works/Kelpie/crates/kelpied/src/daemon.rs#L365-L387), `side_question_env` chép `params.env` vào trước rồi chỉ ghi đè `if let Some(value) = parent_spec.env.get(key)`. Vì cha `Default` không có key `CLAUDE_CONFIG_DIR` trong `parent_spec.env`, giá trị `acc2` không bị xoá! Kết quả thực nghiệm:
     ```json
     "parent_spec_env": {},
     "side_spec_env": { "CLAUDE_CONFIG_DIR": "...\\kelpie-data\\accounts\\claude\\acc2" }
     ```
     Side-question của một phiên Default bị đẩy nhầm sang tài khoản `acc2`!
   - **3F (Cross-agent side-question & OMP):** Nếu gọi `session.side_question` khác loại agent mà không truyền `params.env`, `side_spec_env` là `{}` (rơi về Default). Ngoài ra `side_question_env` chỉ whitelist `CLAUDE_CONFIG_DIR` và `CODEX_HOME`, bỏ qua `OMP_PROFILE` và `KELPIE_ACCOUNT`.

---

### Kịch bản 4 — Kiểm thử Thực tế Daemon Usage Ledger (`usage.summary` / `usage.get`) với Tài khoản phụ

1. **4A — Kiểm tra bề mặt RPC & Transcript có sẵn trên đĩa của tài khoản phụ (`acc2`, `codex-acc2`):**
   - Ghi file transcript Claude hợp lệ (`claude-opus-4-6`, `2000 input + 3000 cache_read + 500 output = 5500 tokens`) vào `<KELPIE_DATA_DIR>\accounts\claude\acc2\projects\<escaped_cwd>\<uuid>.jsonl` và file rollout Codex hợp lệ (`gpt-5-codex`, `4000 input + 800 output = 4800 tokens`) vào `<KELPIE_DATA_DIR>\accounts\codex\codex-acc2\sessions\2026\12\20\rollout-...-<thread>.jsonl`.
   - Gọi RPC trên `kelpied`:
     - `usage.summary` → `{"id": 119, "error": {"message": "unknown method usage.summary"}}`
     - `usage.report` → `{"id": 120, "error": {"message": "unknown method usage.report"}}` *(Lưu ý: `usage_report` là Tauri command ở desktop bridge, không có trên daemon).*
     - `usage.get` → **trả về `0 tokens` cho toàn bộ project, agent và session:**
       ```json
       {
         "agents": {},
         "projects": {},
         "sessions": {
           "6c2edae8-eca3-4bd7-bbd7-c08630500d0c": { "tokens": 0, "usd": 0.0, "cold": false }
         }
       }
       ```
   - **Chứng minh:** `UsageLedger` của `kelpied` ([usage_ledger.rs](file:///D:/Works/Kelpie/crates/kelpied/src/usage_ledger.rs#L156-L167)) **không bao giờ quét thư mục transcript** (dù là `~/.claude` hay `<KELPIE_DATA_DIR>/accounts/...`). Nó chỉ đọc từng file đơn lẻ khi bắt được sự kiện kết thúc turn (`usage_turn_ended` / `usage_read_now`) của một session đang do daemon quản lý.

2. **4B — Live Turn Hook trên tài khoản phụ `acc2`, Gộp chung Ledger giữa các tài khoản & Mất trắng token của Sub-session:**
   - Khi ghi transcript `1750 tokens` (`1000 in + 500 cache_read + 250 out` trên `claude-opus-4-6` = `$0.0115`) cho Session cha `#10` (`CLAUDE_CONFIG_DIR=.../acc2`) và bắn hook thật `kelpied.exe hook claude` (`UserPromptSubmit` → `Stop`) từ bên trong PTY:
     - `usage.get` đọc được file trong `acc2` nhờ `agent_home` kiểm tra `spec.env.get("CLAUDE_CONFIG_DIR")`, cập nhật `projects["proj-1"].today = { tokens: 1750, usd: 0.0115 }` và `agents["claude"].today = { tokens: 1750, usd: 0.0115 }`.
   - **NHƯNG phát hiện 2 lỗi kiến trúc nghiêm trọng:**
     1. **Không có chiều dữ liệu `account` trong `UsageLedger`:** Struct `Tracked` ([usage_ledger.rs](file:///D:/Works/Kelpie/crates/kelpied/src/usage_ledger.rs#L95-L100)) chỉ lưu `{ agent, session, project, usage }`. Mọi chi tiêu của Default, `acc1`, `acc2` đều bị cộng dồn vào một bucket `agents.claude` duy nhất. Khi `setActiveAccount` ([accounts.ts](file:///D:/Works/Kelpie/app/src/lib/accounts.ts#L281)) gọi `refreshUsage()` sau khi đổi tài khoản `agy`/`devin`, `usage.get` vẫn trả về nguyên con số cộng dồn cũ của mọi tài khoản! Ngoài ra với `agy`, `agent_home` ([usage_rpc.rs](file:///D:/Works/Kelpie/crates/kelpied/src/daemon/usage_rpc.rs#L11-L13)) luôn đọc cứng `~/.gemini/antigravity-cli`.
     2. **Mất 100% token của Sub-session trong `UsageLedger` khi dùng tài khoản phụ:** Khi ghi transcript `10,000 tokens` (`9000 in + 1000 out`) vào `acc2` cho Sub-session con `#11` và bắn hook `UserPromptSubmit` → `Stop`, kết quả `usage.get` thực tế:
        ```json
        "587a83a5-97af-4fc5-b47b-5222f8b4d7d0": { "tokens": 0, "usd": 0.0 },
        "projects": { "proj-1": { "today": { "tokens": 1750, "usd": 0.0115 } } }
        ```
        Toàn bộ `10,000 tokens` của sub-session bị ghi nhận là **`0 tokens`** (làm lệch cả cơ chế chặn ngân sách `budget_standing` / `budget_refusal` của project!), do hệ quả dây chuyền từ lỗi 3A (`sub.spawn` đánh rơi `CLAUDE_CONFIG_DIR` nên `agent_home` đi tìm transcript ở `~/.claude` thay vì `acc2`).

---

### Kịch bản 5 — Chạy Unit/Integration Tests Hiện có & Kiểm tra Môi trường GUI WebDriver

1. **Kết quả chạy Unit Tests hiện có:**
   - **Frontend (Vitest):** `pnpm.cmd exec vitest run src/lib/accounts.test.ts src/lib/store-accounts.test.ts src/lib/quota-cache.test.ts src/lib/agent-actions.test.ts src/lib/usage-ledger.test.ts src/lib/usage-report.test.ts` → **PASS 6/6 files, 36/36 tests** (`860 ms`).
   - **Rust (`kelpie` Tauri lib & `kelpied` daemon):**
     - `cargo test -p kelpie --lib accounts` → **PASS 15/15 tests** (`0.62 s`)
     - `cargo test -p kelpie --lib account_swap` → **PASS 17/17 tests** (`5.38 s`)
     - `cargo test -p kelpie --lib usage` → **PASS 36/36 tests**, 2 ignored (`0.32 s`)
     - `cargo test -p kelpied usage_ledger` → **PASS 4/4 tests** (`0.03 s`)
     - `cargo test -p kelpied side_question` → **PASS 9/9 tests** (`0.03 s`)
     - `cargo test -p kelpied account` → **PASS 8/8 tests** (`2.94 s`)

2. **Phân tích lỗ hổng khiến 125 Unit Tests đều PASS nhưng bỏ lọt toàn bộ lỗi thực nghiệm ở Kịch bản 1–4:**
   - **Mock đứt gãy tại ranh giới IPC (`switchSessionAccount` vs `set_env_restart`):** Trong [accounts.test.ts](file:///D:/Works/Kelpie/app/src/lib/accounts.test.ts#L25-L31), test `"allows Antigravity and Devin sessions to switch accounts..."` chỉ gọi hàm thuần `switchRefusal(...)` với `daemon: vi.fn()` bị mock giả, không hề gọi `switchSessionAccount(...)` xuống `kelpied`. Ở chiều ngược lại, [daemon/tests.rs](file:///D:/Works/Kelpie/crates/kelpied/src/daemon/tests.rs#L675-L700) chỉ test `set_env_restart` cho `"claude"` và `"shell"`. Không có bất kỳ integration test nào nối hai đầu để phát hiện `accounts.ts:328` gửi `KELPIE_ACCOUNT` vào một RPC chỉ nhận `CLAUDE_CONFIG_DIR` / `CODEX_HOME`.
   - **Thiếu test chiều ngược cho `side_question_env`:** [daemon/tests.rs](file:///D:/Works/Kelpie/crates/kelpied/src/daemon/tests.rs#L385-L395) chỉ test cha có `CLAUDE_CONFIG_DIR` (`acc2`) ghi đè `params.env` (`acc1`), bỏ sót chiều ngược khi cha ở Default (`env = {}`) nhận `params.env` (`acc2`) từ UI.
   - **Không có bất kỳ test nào cho `sub.spawn` kế thừa tài khoản:** Toàn bộ `crates/kelpied/src/subs/tests.rs` test quyền/cap/mail trên Default env, không có test nào mở cha trên `CLAUDE_CONFIG_DIR` / `CODEX_HOME` rồi kiểm tra `child.spec().env`.
   - **E2E script `scripts/e2e/accounts.py` cũng chưa test `switchSessionAccount` hay `sub.spawn`:** Khi đọc [scripts/e2e/accounts.py](file:///D:/Works/Kelpie/scripts/e2e/accounts.py#L1-L197), kịch bản chỉ kiểm tra tạo account, `setActiveAccount` cho session mới, floating sign-in, history list và automation, chưa hề gọi đổi tài khoản trên session đang chạy hay mở sub-session.

3. **Kiểm tra khả năng chạy GUI WebDriver (`tauri-driver` + `msedgedriver`):**
   - `tauri-driver.exe`: **CÓ SẴN** tại `%USERPROFILE%\.cargo\bin\tauri-driver.exe`.
   - `msedgedriver.exe`: **KHÔNG TÌM THẤY** trên `PATH`, biến `MSEDGEDRIVER`, `C:\Program Files (x86)\Microsoft\Edge`, hay trong `%USERPROFILE%`. Theo `scripts/e2e/smoke_support.py:16-22`, `tauri-driver` trên Windows bắt buộc cần `msedgedriver.exe` khớp phiên bản Edge WebView2 để khởi tạo phiên W3C WebDriver, nên GUI E2E qua WebDriver chưa thể chạy trên máy hiện tại cho tới khi cài `msedgedriver.exe`.

---

### Kịch bản 6 — Xác nhận Dọn dẹp Môi trường (Cleanup Verification)

- Gọi `daemon.shutdown` `{"kill_sessions": true}` trên `kelpie-test-acct-sync` → trả về `{"id": 128, "result": true}`.
- Tiến trình daemon test (`PID 22320`) đã thoát hoàn toàn với **`exit_code: 0`**.
- Kiểm tra mở lại named pipe `\\.\pipe\kelpie-test-acct-sync` → **`pipe_exists_after_shutdown: false`**.
- Xóa toàn bộ thư mục dữ liệu test `<scratch>\tmp-runtime` (bao gồm `.git`, `kelpie-data`, `live-creds`, `fake-home`, `localappdata`) → **`temp_dir_removed: true`** (`Test-Path` xác nhận `False`).
- Kiểm tra `Get-Process` và `git status --short`: hai tiến trình `kelpied` thật của user (từ `12/19/2026`, PID `3756` và `19528`) hoàn toàn không bị đụng chạm; không có bất kỳ file code nào trong repo bị sửa đổi.

---

## 3. Khuyến nghị Khắc phục Ưu tiên (Dựa trên Bằng chứng Thực nghiệm)

1. **[P0 - Critical] Sửa đứt gãy hợp đồng `switchSessionAccount` ↔ `session.set_env_restart` cho Swap Agents (`agy`, `devin`) và Chat View:**
   - Trong [session_rpc.rs](file:///D:/Works/Kelpie/crates/kelpied/src/daemon/session_rpc.rs#L85-L115): hỗ trợ cập nhật `KELPIE_ACCOUNT` (chuỗi ID tài khoản hợp lệ hoặc `"default"`) rồi gọi `self.restart(handle)` cho `"agy"` và `"devin"` (và `OMP_PROFILE` cho `"omp"` nếu cho phép).
   - Trong [accounts.ts](file:///D:/Works/Kelpie/app/src/lib/accounts.ts#L298-L336):
     - Sửa `switchRefusal`: bỏ `!isSwapAgent(s.kind)` ở kiểm tra `if (s.chat)` **hoặc** dùng `reloadChatSession` (thay thế chat process qua `replaceChat` với `KELPIE_ACCOUNT` mới) thay vì gọi `session.set_env_restart` trên phiên Chat!
     - Bọc `session.set_env_restart` của nhánh `isSwapAgent` bằng `try/catch` gọi `await store.resumeSession(s.id)` khi lỗi để **không bao giờ bỏ rơi session ở trạng thái chết (`alive: false`)**.
2. **[P0 - Critical] Truyền & Đồng bộ tài khoản cho `sub.spawn` và `run.create`:**
   - Trong `child_params` ([sub_rpc.rs](file:///D:/Works/Kelpie/crates/kelpied/src/daemon/sub_rpc.rs#L161-L171)): khi `plan.agent == caller.kind`, bắt buộc kế thừa biến tài khoản của cha (`CLAUDE_CONFIG_DIR`, `CODEX_HOME`, `OMP_PROFILE`, `KELPIE_ACCOUNT`) từ `caller.env`.
   - Khi `plan.agent != caller.kind`: đồng bộ danh sách tài khoản active mặc định (`active_account_env` per agent) từ app xuống daemon (tương tự `mobile.set_launch` tại API 38 vốn đã gửi `agents: [{kind, label, args, env}]`!) để `sub.spawn` khác loại agent và `run` tasks lấy đúng tài khoản active hiện tại của user thay vì rơi về `~/.claude` / `~/.codex`.
3. **[P1 - High] Sửa rò rỉ ngược trong `side_question_env` & Kiểm tra transcript của Codex trước khi restart:**
   - Trong `side_question_env` ([daemon.rs](file:///D:/Works/Kelpie/crates/kelpied/src/daemon.rs#L365-L387)): nếu `kind == parent_spec.kind`, chỉ lấy biến home từ `parent_spec.env` (nếu `parent_spec.env` không có tức là cha dùng Default → phải `env.remove(key)` thay vì giữ lại `params.env` của UI!). Bổ sung hỗ trợ `OMP_PROFILE` / `KELPIE_ACCOUNT`.
   - Trong `Daemon::resume_for` ([daemon.rs](file:///D:/Works/Kelpie/crates/kelpied/src/daemon.rs#L608)): kiểm tra `agents::codex_thread_saved(id, codex_home)` trước khi gắn `Resume::Id(id)` cho Codex, tránh gọi `codex resume <id>` vào thư mục `CODEX_HOME` không có file rollout.
4. **[P1 - High] Đồng bộ tài khoản cho Shell Pane & Bổ sung chiều `account` cho `UsageLedger`:**
   - Khi mở Shell pane trong project (hoặc qua tuỳ chọn `"Export active agent accounts to shell terminals"`), tiêm `CLAUDE_CONFIG_DIR` / `CODEX_HOME` / `OMP_PROFILE` của active account vào `env` của Shell pane để CLI gõ tay đồng nhất với UI.
   - Thêm trường `account` (hoặc `home`) vào `Tracked` trong [usage_ledger.rs](file:///D:/Works/Kelpie/crates/kelpied/src/usage_ledger.rs#L95-L100) để `usage.get` tách bạch chi tiêu theo từng tài khoản thay vì gộp chung toàn máy.
