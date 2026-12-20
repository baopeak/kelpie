# Báo cáo Nghiên cứu Chuyên sâu: Quản lý Đa Tài khoản, Theo dõi Quota Đồng thời, Luân chuyển Tài khoản và Đánh giá Kiến trúc API Proxy cho `claude`, `codex`, `agy`

- **Ngày thực hiện:** 2026-12-20
- **Phạm vi khảo sát:** Mã nguồn sơ cấp trên GitHub (kèm commit SHA, đường dẫn file và dòng lệnh), tài liệu chính thức của Anthropic / OpenAI / Google Antigravity, kết quả thực thi `--help` trên CLI cài đặt cục bộ (`claude 2.1.353`, `codex-cli 0.179.0`, `agy 1.6.1`), và mã nguồn hiện tại của Kelpie (`D:\Works\Kelpie`).
- **Nguyên tắc an toàn:** Toàn bộ khảo sát được thực hiện thuần túy trên mã nguồn, tài liệu công khai và `--help` của CLI; tuyệt đối không đọc hay can thiệp vào bất kỳ tệp credential/keychain thật nào trên máy người dùng.

---

## Tóm tắt Điều hành & Kết luận Kiến trúc Cốt lõi

1. **Trả lời câu hỏi trọng tâm — "Có nên thiết kế API Proxy trung gian để gom và xoay vòng tài khoản subscription (`claude`, `codex`, `agy`) không?": KHÔNG cho luồng OAuth Subscription.**
   Bằng chứng kỹ thuật trực tiếp từ mã nguồn của các hệ thống proxy lớn nhất hiện nay (`router-for-me/CLIProxyAPI`, `Wei-Shaw/claude-relay-service`, `lbjlaq/Antigravity-Manager`, `farion1231/cc-switch`) cùng tài liệu và mã nguồn chính thức của 3 CLI chứng minh rằng đặt HTTP MITM Proxy ở giữa cho các gói OAuth cá nhân/doanh nghiệp gây đứt gãy tính năng gốc và mang rủi ro khóa tài khoản rất cao:
   - **Với Claude Code (`2.1.220+` → `2.1.353`):** Khi `ANTHROPIC_BASE_URL` trỏ ra ngoài `https://api.anthropic.com`, binary gốc của Claude Code tự động **tắt chữ ký kiểm chứng thân gói tin theo từng request `cch`** (`xxHash64` với seed `0x4D659218E32A3268` nhúng trong `x-anthropic-billing-header`), tắt `Remote Control`, tắt mặc định `fine-grained tool streaming`, bỏ qua tải `Organization policy`, và dùng ngăn xếp HTTP/TLS khác với BoringSSL Post-Quantum (`X25519MLKEM768` + `ML-DSA`) của Bun runtime gốc. Khi proxy chuyển tiếp token OAuth `claude.ai` không có `cch` hợp lệ lên `api.anthropic.com`, hệ thống Anthropic phân loại lưu lượng thành ứng dụng OAuth bên thứ ba (`seven_day_oauth_apps`), trừ thẳng vào `extra_usage` hoặc trả `403`/`429`.
   - **Với Codex CLI (`0.179.0`):** Gói ChatGPT Plus/Pro/Team dùng endpoint nội bộ `https://chatgpt.com/backend-api/` với kết nối **stateful duplex WebSockets** (`responses_websocket.rs`), neo trạng thái phiên theo `previous_response_id`, mã hóa khối suy luận `encrypted_content` gắn với định danh tổ chức/backend, và tự động lược bỏ internal tool metadata (`include_internal_metadata = false`) khi `base_url` không phải `https://api.openai.com` hoặc `chatgpt.com`. Xoay tài khoản ngầm ở tầng HTTP proxy giữa chừng một phiên làm hỏng chuỗi `previous_response_id` / `encrypted_content` và vô hiệu hóa lệnh `/status` native.
   - **Với Antigravity (`agy 1.6.1`):** Hệ thống `agy config` tách bạch hoàn toàn Google OAuth (`daily-cloudcode-pa.googleapis.com/v1internal` với envelope nội bộ `requestType: "agent"`, `trajectory_id`, `thoughtSignature`) khỏi chế độ custom gateway: ngay khi bật `gateway.enabled = true`, `agy` **vô hiệu hóa Google OAuth** và chuyển sang wire format `genai` hoặc `openai`. Các dự án giả lập envelope `v1internal` qua proxy (`Antigravity-Manager`, `CLIProxyAPI`) liên tục ghi nhận làn sóng lỗi `403 Forbidden`, `429` chặn theo cụm từ hệ thống và khóa tài khoản Google. Ngay cả `farion1231/cc-switch` (162k+ stars) cũng đặt **"lằn ranh đỏ" (red line)** trong thiết kế: cấm đưa tài khoản OAuth chính thức của Claude và Antigravity vào local proxy/failover pool.

2. **Kiến trúc tối ưu cho Kelpie:**
   Thay vì API Proxy cho OAuth, hướng đi bền vững và đồng bộ 100% tính năng gốc là nâng cấp kiến trúc sẵn có của Kelpie thành **Shared-State Profile Vault + Directory Junctions/Symlinks + Zero-Touch Background Multi-Account Poller + Seamless Dual-Mode Switcher (Terminal & Chat)**:
   - **Giữ kết nối trực tiếp từ CLI chính chủ tới upstream** (bảo toàn 100% chữ ký `cch`, TLS fingerprint, WebSocket, built-in `web_search`, subagents, prompt cache, `/usage`, `/status`).
   - **Xóa bỏ tình trạng phân mảnh cấu hình và lịch sử** của `CLAUDE_CONFIG_DIR` / `CODEX_HOME` bằng cách dùng **OS Directory Junctions (Windows) / Symlinks (macOS/Linux)** cho toàn bộ thư mục chia sẻ (`projects/`, `skills/`, `rules/`, `agents/`, `plugins/` của Claude; `sessions/`, `sqlite/`, `skills/`, `memories/` của Codex) và đồng bộ hai chiều tệp cấu hình (`settings.json`, `CLAUDE.md`, MCP trong `.claude.json`, `config.toml`), chỉ cô lập duy nhất tệp định danh/credential (`auth.json`, `.credentials.json`, `oauthAccount`).
   - **Mở khóa chuyển tài khoản trực tiếp ngay trong Chat View không cần bật ra Terminal** bằng cách kết hợp cơ chế `replaceChat` đã có trong `app/src/chat/mode-switch.ts` với cờ chính thức `--allow-account-switch` của `claude -p` và shared `projects/` / `sessions/`.
   - **Khắc phục triệt để xung đột daemon & split-token của `agy 1.6.1`** bằng cách xử lý đủ cặp tệp split-token (`antigravity-oauth-token` + `jetski-standalone-oauth-token`), tiền tố `go-keyring-base64:` trên macOS, poll quota qua thư mục tạm cô lập (`AGY_CLI_FORCE_FILE_TOKEN_STORAGE=true`) thay vì mượn/ghi đè OS keyring thật (`with_borrowed_live`), và phối hợp `agy server restart` / `--no-server` / `agy acp --process-per-session --gemini-dir`.

---

## Mục 1: Phân tích Chuyên sâu Mã nguồn `datlechin/pitboard`

- **Nguồn sơ cấp:** Repository [`datlechin/pitboard`](https://github.com/datlechin/pitboard) tại commit HEAD `471eb68a2dbb9d46192a7d7d0e64c7ead821f169`.

### 1.1. Kiến trúc tổng thể, Stack công nghệ & Phạm vi Provider

Pitboard là công cụ theo dõi hạn mức sử dụng (usage/pace) và chuyển đổi nhanh tài khoản đăng nhập cho các CLI lập trình AI, được thiết kế theo mô hình **Rust Core + Native OS Shells** (`Cargo.toml:1-40`, `ARCHITECTURE.md:18-45`):

- **Tầng lõi Rust (`crates/`):**
  - `pitboard-core`: Chứa toàn bộ logic lưu trữ vault, cơ chế khóa tệp tương thích CLI gốc, adapter cho từng provider, bộ lập lịch ngân sách hỏi API (polling budget) và công thức tính tốc độ tiêu thụ (pace).
  - `pitboard`: Binary CLI độc lập (trên Windows kèm `pitboardw.exe` subsystem GUI không hiện cửa sổ console để chạy nền trong Task Scheduler, `ARCHITECTURE.md:623-636`).
  - `pitboard-model`: Tầng state actor xuất binding C/Swift/Kotlin/C# qua **UniFFI** cho các ứng dụng giao diện native (`ARCHITECTURE.md:31-38`).
- **Tầng giao diện Native (`apps/`):**
  - macOS: Swift / AppKit menu bar + WidgetKit (`apps/macos`).
  - Windows: C# / WinUI 3 system tray + Taskbar Jump List (`apps/windows`).
  - Linux: Rust GTK4 / libadwaita + KDE Plasma QML widget (`apps/linux`).
- **Các công cụ hỗ trợ (chỉ 4 công cụ, không hỗ trợ Cursor/Copilot):**
  1. Claude Code (`claude`)
  2. OpenAI Codex CLI (`codex`)
  3. Google Antigravity CLI (`agy`)
  4. Claude Desktop trên macOS (`desktop`) (`README.md:14-18`, `ARCHITECTURE.md:11-24`).

### 1.2. Cơ chế Đăng nhập Đa Tài khoản ("Parked Logins"), Mã hóa Vault & Bảo vệ Refresh Token

Khác với hướng tách thư mục profile cho từng phiên, Pitboard chọn triết lý **Global In-Place Credential Swap**: giữ nguyên `~/.claude` và `~/.codex` dùng chung cho mọi tài khoản, còn các tài khoản không hoạt động được cất ("parked") vào kho riêng `~/.pitboard/` (`README.md:19-21`, `ARCHITECTURE.md:440-482`).

1. **Lưu trữ và mã hóa Vault (`crates/pitboard-core/src/store/vault.rs:14-89`, `ARCHITECTURE.md:452-475`):**
   - **Windows:** Tệp nhị phân trong `~/.pitboard/vault/` được mã hóa bằng **Windows DPAPI** (`CryptProtectData` ở phạm vi `CurrentUser`) kèm chuỗi entropy cố định theo từng dịch vụ `pitboard-vault-1\0<service>`. Không dùng Windows Credential Manager cho vault vì CredMan giới hạn kích thước blob 2560 bytes (`vault.rs:14-56`).
   - **macOS:** Gọi `/usr/bin/security` lưu vào macOS Keychain (`ARCHITECTURE.md:455-457`).
   - **Linux:** Ưu tiên Secret Service (D-Bus), fallback xuống tệp quyền `0600` trong `~/.pitboard/vault/` (`ARCHITECTURE.md:462-474`).

2. **Quy trình thêm tài khoản (`pitboard enroll <label> --sign-in`) không làm hỏng phiên đang chạy:**
   Pitboard phát hiện một bẫy cực kỳ quan trọng của các CLI: nếu gọi `codex login` hoặc `codex logout` ngay trên thư mục thật `~/.codex`, Codex CLI sẽ gửi `POST https://auth.openai.com/oauth/revoke` làm **hủy (revoke) luôn refresh token của tài khoản cũ** (`crates/pitboard-core/src/provider/codex/assumptions.rs:584-594`, gắn nhãn `ParkSemantics::MoveOnly`). Vì vậy, Pitboard luôn chạy trình đăng nhập gốc của từng CLI bên trong một **thư mục tạm hoàn toàn cô lập**, sau đó thu hoạch token đưa thẳng vào vault:
   - **Claude Code (`provider/claude/engine.rs:230-243`):** Chạy `claude auth login` với `CLAUDE_CONFIG_DIR=<tmp>`, đồng thời gỡ bỏ `CLAUDE_SECURESTORAGE_CONFIG_DIR` và `CLAUDE_CODE_FORCE_WINDOWS_CREDMAN` để buộc CLI ghi vào tệp tạm thay vì ghi đè CredMan/Keychain thật.
   - **Codex CLI (`provider/codex/engine.rs:321-333`):** Chạy `codex -c cli_auth_credentials_store="file" login` với `CODEX_HOME=<tmp>`, ép lưu ra `<tmp>/auth.json` rồi niêm phong vào vault.
   - **Antigravity (`provider/agy/engine.rs:133-147`):** Chạy `agy` với `HOME`/`USERPROFILE=<tmp>`, `AGY_CLI_FORCE_FILE_TOKEN_STORAGE=true` và `AGY_CLI_CDE_AUTH_ACTION=login`, thu hoạch token từ tệp fallback trong `<tmp>/.gemini/...`.

3. **Xử lý Single-Use OAuth Refresh Token & Khóa Tương tranh (`proper-lockfile`):**
   Cả Anthropic, OpenAI Auth0 và Google/Antigravity đều có cơ chế xoay refresh token; nếu hai tiến trình cùng đem một `refresh_token` đi đổi, tiến trình đến sau sẽ gặp `invalid_grant` hoặc làm mất hiệu lực chuỗi token. Pitboard giải quyết bằng ba lớp bảo vệ:
   - **Tái tạo chính xác giao thức khóa thư mục `proper-lockfile` của Claude Code (`crates/pitboard-core/src/lock.rs:27-46`, `provider/claude/assumptions.rs:692-739`):** Khi đọc hoặc tráo credential của Claude, Pitboard chiếm đồng thời khóa `.oauth_refresh.lock` và `<storage_dir>.lock` (stale timeout 60s, cập nhật `mtime` heartbeat mỗi 5s) cùng `.storage-write.lock` (stale 15s, heartbeat 7.5s). Nhờ vậy, không một tiến trình `claude` hay `daemon.lock` nào đang chạy có thể tiêu thụ refresh token đúng lúc Pitboard đang cất tài khoản đó vào vault.
   - **Nguyên tắc "Chỉ làm mới tài khoản đang đỗ (Parked-Only Renewal)" (`provider/claude/api.rs:5-7`):** Pitboard không bao giờ tự ý refresh token của tài khoản *active* đang nằm ở `~/.claude` hay `~/.codex` (nhường hoàn toàn việc đó cho bản thân CLI đang chạy), mà chỉ chạy tác vụ nền hàng ngày (launchd / systemd timer / Windows Task Scheduler) để làm mới các tài khoản *parked* sắp hết hạn trong vault.
   - **Neo thời gian hết hạn theo đồng hồ máy chủ (`provider/claude/api.rs:42-55`):** Tính `expiresAt` từ header HTTP `Date` của phản hồi thay vì `SystemTime::now()` cục bộ để tránh lỗi lệch giờ máy trạm.

### 1.3. Cơ chế Theo dõi Usage/Quota Đồng thời Nhiều Tài khoản, Chống `429` & Tính Pace

Pitboard đọc hạn mức của toàn bộ các tài khoản (cả *active* lẫn *parked*) song song mà không cần tráo phiên làm việc của CLI:

| Công cụ | Nguồn lấy Quota trong Pitboard | Chi tiết kỹ thuật & Bảo vệ Token (trích dẫn mã nguồn) |
| :--- | :--- | :--- |
| **Claude Code** | 1. HTTP `GET https://api.anthropic.com/api/oauth/usage?cedar_ember=1&skip_spend=1`<br>2. Hook `statusline` (0 tốn request mạng) | Gửi `Authorization: Bearer <accessToken>`, `anthropic-beta: oauth-2025-04-20`, `x-app: cli`, `User-Agent: claude-cli/2.1.335 (external, cli)` (`provider/claude/api.rs:413-441`). Hỗ trợ đọc cả hạn mức 5h (`five_hour`), 7 ngày (`seven_day`, `seven_day_sonnet`, `seven_day_opus`), `extra_usage`, và lượt reset dự trữ (`cedar_ember`). Khi người dùng đang gõ lệnh trong Claude, hook `statusline.rs:1-40` đẩy thẳng JSON rate-limit từ response của Claude sang cache của Pitboard mà không cần gọi API. |
| **Codex CLI** | HTTP `GET https://chatgpt.com/backend-api/wham/usage` (kèm `/wham/rate-limit-reset-credits`) | Gửi `Authorization: Bearer <access_token>` và header `chatgpt-account-id` (`provider/codex/api.rs:334-410`). Pitboard kiểm tra chéo `account_id` và `user_id` trong JSON trả về phải khớp với JWT đã hỏi để tránh hiển thị nhầm workspace. |
| **Antigravity (`agy`)** | **Không gọi HTTP trực tiếp tới Google**; chạy subprocess `agy -p "/usage" --output-format json` | Tạo thư mục home tạm `~/.pitboard/runs/agy-<hash>`, bật `AGY_CLI_FORCE_FILE_TOKEN_STORAGE=true` (`provider/agy/run.rs:34-121`). Điểm tinh tế: với tài khoản *active*, Pitboard chỉ chép `AccessOnly` (**cắt bỏ `refresh_token`**) vào thư mục tạm để subprocess không bao giờ xoay mất refresh token của phiên thật; với tài khoản *parked*, Pitboard chép `Whole` và nếu `agy` tự refresh thì thu hồi token mới cập nhật ngược lại vào vault (`run.rs:58-114`). |

- **Thuật toán Ngân sách Hỏi API Thích ứng (Adaptive Polling Budget — `usage/budget.rs:36-50, 146-175, 437-450`):**
  - Khoảng cách tối thiểu giữa hai lần hỏi một tài khoản được tính bằng **1% độ dài cửa sổ ngắn nhất**: `floor = shortest_window_seconds / 100`. Với cửa sổ 5h (`18000s`), chu kỳ sàn là **180 giây (3 phút)**; với tài khoản *parked* chỉ có cửa sổ 7 ngày (`604800s`), chu kỳ sàn tự giãn ra thành **6048 giây (~100 phút)**; riêng tài khoản *active* luôn được giới hạn trần ở 180 giây để giao diện kịp thời cập nhật.
  - Trạng thái lịch hỏi và backoff được lưu bền vững vào `~/.pitboard/asking.json` dùng chung giữa cả GUI tray, CLI và tiến trình watch nền.
  - Khi gặp HTTP `429`, Pitboard đọc header `Retry-After` (hoặc nhân đôi backoff từ `60s` lên tối đa `3600s`) và **khóa cứng mọi nỗ lực gọi lại kể cả khi người dùng bấm làm mới thủ công (`--fresh`)** cho tới khi hết hạn phạt (`budget.rs:437-450`).
- **Công thức Tính Pace (Tốc độ đốt quota — `usage/pace.rs:20-103`):**
  - Mức tiêu thụ kỳ vọng theo thời gian tuyến tính được neo tại thời điểm đọc mẫu `reading.at` (không trôi ảo theo đồng hồ hiện tại khi dữ liệu đã cũ): `expected = (gone / window_length) * 100`.
  - Bỏ qua cảnh báo trong 3% thời gian đầu cửa sổ (`TOO_EARLY = 3.0%`), áp dụng biên độ dung sai `MARGIN = 5.0%` để phân loại trạng thái (`Ahead` / `OnTrack` / `Behind`) và nội suy thời điểm cạn sạch quota `runs_out_in`.

### 1.4. Cơ chế Switch/Rotate Tài khoản, Phát hiện "Hot-Adoption" & Giới hạn Thực tế

1. **Cơ chế tráo tài khoản tại chỗ (Splicing Swap):**
   - Với **Claude Code**, thay vì chép đè nguyên tệp `.credentials.json`, Pitboard chỉ **ghép (splice) đúng 7 trường gắn với tài khoản** (`claudeAiOauth`, `organizationUuid`, `trustedDeviceToken`, `trustedDeviceEnrolledAfterRefusalAtMs`, `enterpriseGateway`, `designOauth`, `cloudSessionsOauth`), giữ nguyên các khóa cấp máy như `coworkRemoteDevice`, đồng thời cập nhật mục `oauthAccount` trong `~/.claude.json` và xóa `profileFetchedAt` (`provider/claude/assumptions.rs:740-764`, `provider/claude/engine.rs:195-218`).
   - **Phát hiện quan trọng về Hot-Adoption của Claude Code:** Qua bộ kiểm thử thực nghiệm (`pitboard-conformance`), Pitboard chứng minh rằng **tiến trình `claude` đang mở tự động nhận tài khoản mới mà không cần khởi động lại**: trên Windows (file store), `claude` kiểm tra `mtime` của `.credentials.json` trước mỗi lượt gọi (`assumptions.rs:1559`); trên macOS Keychain / Linux, `claude` chỉ cache credential trong bộ nhớ 30 giây và tự nạp tài khoản mới trong vòng **~33 giây** (`assumptions.rs:766-783`), miễn là không còn tệp `.credentials.json` cũ nằm sót phía sau Keychain/CredMan (`fallback_file_pins_session_login`, `assumptions.rs:1084`).
   - Nhờ đặc tính hot-adoption này, Pitboard cài đặt tính năng **Auto-Switch chủ động ở ngưỡng 95% quota** (`duty/autoswitch.rs:1-85`, thời gian chống dao động `SETTLING_SECONDS = 300`), nhưng **chỉ bật duy nhất cho Claude Code**.

2. **Bốn giới hạn kiến trúc của Pitboard khi đặt vào bài toán Workbench đa dự án như Kelpie:**
   - **Không thể chạy song song 2 phiên của cùng một CLI bằng 2 tài khoản khác nhau:** Vì Pitboard tráo trực tiếp tệp toàn cục (`~/.claude`, `~/.codex`, OS Keyring), mọi cửa sổ mới đều dùng chung một slot duy nhất.
   - **Codex CLI không bao giờ tự nhận tài khoản mới khi đang chạy (`Adoption::RestartRequired`):** Tiến trình `codex` giữ chặt token trong RAM và từ chối/hủy refresh nếu phát hiện `account_id` trên đĩa đã đổi (`provider/codex/assumptions.rs:596-625`).
   - **Antigravity (`agy`) bị khóa cứng không cho switch khi còn bất kỳ tiến trình nào đang mở (`provider/agy/holders.rs:44-160`):** Nếu người dùng đang mở Antigravity IDE (`Antigravity.exe` / `language_server`) hoặc một cửa sổ `agy` khác, Pitboard buộc phải báo lỗi từ chối switch vì tiến trình đang sống sẽ ghi đè token cũ từ bộ nhớ xuống lại keyring/file.
   - **Phụ thuộc subprocess `agy -p "/usage"` để đọc quota Antigravity:** Việc phải khởi chạy tiến trình `agy` thật trong thư mục tạm tốn tài nguyên hơn nhiều so với gọi thẳng endpoint Cloud Code Assist `fetchAvailableModels` như Kelpie đang có ở Tier 1 (`app/src-tauri/src/usage/agy.rs:28-57`).

---

## Mục 2: Khảo sát Mã nguồn Các Dự án Tiêu biểu Khác trên GitHub

### 2.1. Nhóm A — Account Switcher & Multi-Account Usage Monitor

#### 1. `steipete/CodexBar` (commit `1a9a8cba8b445d351b10a263bbe7317e8b0cd486`, ~23.8k stars, Swift)
- **Kiến trúc:** Ứng dụng thanh menu macOS + CLI Linux giám sát hạn mức cho hơn 25 provider AI (`README.md`).
- **Quản lý đa tài khoản Codex:** Thay vì tráo tệp `~/.codex/auth.json` toàn cục, CodexBar cấp cho mỗi tài khoản phụ một thư mục `managedHomePath` riêng biệt (`Sources/CodexBarCore/CodexManagedAccounts.swift:4-25`), định danh bằng cặp `workspaceAccountID` và băm `authFingerprint` (SHA-256) để phát hiện trùng lặp workspace.
- **Đọc usage Antigravity không đụng tới OAuth sống:** Ngoài probe trạng thái qua cổng local server (`Sources/CodexBarCore/Providers/Antigravity/AntigravityStatusProbe.swift:79-260`), CodexBar có mô-đun đọc SQLite chỉ-đọc không khóa (`immutable=1` / read-only URI) trực tiếp trên cơ sở dữ liệu hội thoại cục bộ của Antigravity, giải mã các trường protobuf `gen_metadata` và `steps` để thống kê token tiêu thụ offline (`AntigravityLocalSQLite.swift:83-250`).

#### 2. `farion1231/cc-switch` (commit `8cb37ad549afa472501cd595aa4ee5f28612dde7`, ~162.6k stars, Rust / Tauri 2)
- **Kiến trúc lai (Hybrid Switcher + Local Rust Proxy `127.0.0.1:15721`):** `cc-switch` vừa quản lý cấu hình/MCP/skills/prompts thống nhất cho Claude Code, Codex, Gemini, OpenCode, OpenClaw và Antigravity, vừa tích hợp một máy chủ proxy cục bộ viết bằng Rust có circuit breaker và hàng đợi failover (`docs/user-manual/en/4-proxy/4.1-service.md`, `4.3-failover.md`).
- **Phát hiện kiến trúc đặc biệt quan trọng — "Lằn ranh đỏ" đối với tài khoản OAuth chính thức:**
  Trong cả tài liệu người dùng lẫn tài liệu thiết kế kiến trúc nội bộ, nhóm phát triển `cc-switch` quy định rõ ràng **cấm đưa tài khoản đăng nhập OAuth chính thức của Claude Pro/Max và Antigravity vào local proxy / failover queue**:
  - `docs/user-manual/en/2-providers/2.2-switch.md:54` và `4.3-failover.md:20`: Tài khoản Official Login chỉ được chuyển bằng cách ghi cấu hình trực tiếp (direct live config switch), không đi qua proxy tiếp quản hay auto-failover.
  - `docs/agy-route-stack-design-zh.md:18, 128`: Nêu rõ nguyên tắc thiết kế: *"Theo thỏa thuận người dùng, gói thuê bao chính thức không được đưa vào định tuyến và gom nhóm; đăng nhập chính thức của `agy` đi qua giao diện nội bộ của Google, CC Switch tuyệt đối không mạo danh client (lằn ranh đỏ)"*.
- **Hai kỹ thuật đồng bộ hóa cực giá trị từ mã nguồn `cc-switch`:**
  1. **Cô lập `agy` bằng cờ `--gemini_dir=<private_dir>` kết hợp Junction/Hardlink thư mục `config/` (`docs/agy-integration-zh.md:64`):** `agy` hỗ trợ truyền `--gemini_dir` để tách thư mục trạng thái riêng cho từng profile trong khi dùng directory junction / hardlink để chia sẻ toàn bộ MCP, skills và plugins bên trong `config/`.
  2. **Đồng bộ lịch sử Codex qua `state_5.sqlite` và cảnh báo phân mảnh `model_provider` (`src-tauri/src/codex_state_db.rs:19-80`, `docs/guides/codex-unified-session-history-guide-en.md:18-45, 174-200, 290-305`):** Từ các bản Codex CLI mới, danh sách phiên khi mở `codex resume` không chỉ quét tệp `.jsonl` trong `sessions/` mà còn truy vấn bảng `threads` trong cơ sở dữ liệu SQLite `<CODEX_HOME>/state_5.sqlite` (và `<CODEX_HOME>/sqlite/state_5.sqlite`), đồng thời lọc theo trường `model_provider`. Nếu đổi `model_provider` từ `"openai"` sang tên custom proxy, toàn bộ lịch sử cũ biến mất khỏi ngăn kéo mặc định; ngoài ra khối suy luận `encrypted_content` trong `.jsonl` được mã hóa theo khóa của từng backend nên không thể đem sang provider khác giải mã.

#### 3. `lbjlaq/Antigravity-Manager` (commit `768b1eefcfb9b1d934a43e9295062c9731157f2c`, ~35.7k stars, Rust / Tauri)
- **Hai chế độ hoạt động:**
  1. **Chuyển tài khoản trực tiếp cho Antigravity Desktop IDE (`src-tauri/src/modules/db.rs:146-320`):** Đóng ứng dụng IDE, mở tệp SQLite `%APPDATA%\Antigravity\User\globalStorage\state.vscdb`, ghi đè bảng `ItemTable` tại khóa `antigravityUnifiedStateSync.oauthToken` (chứa cấu trúc protobuf lồng nhau gồm `oauthTokenInfoSentinelKey` và JSON `authStateWithContextSentinelKey`), cập nhật `cloudcode.userState`, xoay `telemetry.serviceMachineId` và **xóa khóa `jetskiStateSync.agentManagerInitState`** để ép Agent Manager nạp lại định danh mới khi mở lại.
  2. **Reverse-Engineered Local API Proxy (`docs/JEIKL_ANTIGRAVITY_CLIENT_CAPTURE.md`, `src-tauri/src/modules/auto_switch.rs:212-240`):** Đóng gói lại các yêu cầu chuẩn OpenAI/Anthropic thành envelope nội bộ gửi tới `daily-cloudcode-pa.googleapis.com/v1internal` với `requestType: "agent"`, `trajectory_id` và `thoughtSignature`.
- **Thực trạng vận hành từ Issue Tracker & mã nguồn xử lý lỗi:** Chế độ proxy liên tục hứng chịu các đợt quét từ Google dẫn đến lỗi `403 Forbidden`, `429` kéo dài hoặc thu hồi token `invalid_grant` (`docs/proxy-invalid-grant.md`, GitHub Issues `#649`, `#655`, `#1883`, `#4238`), buộc dự án phải viết logic tự động khóa (auto-disable) tài khoản ngay khi dính `403`/`invalid_grant`.

---

### 2.2. Nhóm B — Local API Proxy / OAuth Pool / Router

#### 4. `router-for-me/CLIProxyAPI` (commit `bdfbde680ea9ab11d8d8565cf4dc451234caea05`, ~61.0k stars, Go)
Đây là dự án proxy gom OAuth pool phổ biến nhất hiện nay (hỗ trợ Claude Code, Codex, Gemini CLI, Antigravity, Qwen), vì vậy mã nguồn của nó phản ánh chân thực nhất **cái giá kỹ thuật của cuộc chạy đua vũ trang (cat-and-mouse game)** khi đứng làm proxy giữa CLI và nhà cung cấp:

- **Bắt buộc giả mạo chữ ký thân gói tin `cch` của Claude Code (`internal/runtime/executor/claude_signing.go:19-24, 271-335`):**
  Trong chú thích đầu tệp `claude_signing.go:19-24`, tác giả ghi rõ kết quả dịch ngược Claude Code `v2.1.220+`:
  - Khi chạy trực tiếp với `api.anthropic.com`, binary gốc của Claude Code chuẩn hóa chuỗi JSON body và băm bằng **`xxHash64` với seed cứng `0x4D659218E32A3268`**, lấy 5 ký tự hex gắn vào `system[0].text` dưới dạng:
    `x-anthropic-billing-header: cc_version=2.1.353.<fingerprint>; cc_entrypoint=cli; cch=<5-hex>;`
  - **Điểm chí mạng:** Khi người dùng đặt `ANTHROPIC_BASE_URL` trỏ về local proxy (`http://127.0.0.1:...`), hàm `isFirstPartyBaseURL()` bên trong binary Claude Code trả về `false` và **Claude Code ngừng ký `cch` cho từng request**! Do đó, `CLIProxyAPI` phải tự tái tạo lại thuật toán băm `xxHash64(body, 0x4D659218E32A3268)` và viết lại `system[0].text` trên mọi gói tin trước khi gửi lên Anthropic. Chỉ cần Anthropic đổi seed hoặc thuật toán trong bản cập nhật CLI kế tiếp, toàn bộ proxy bị lộ ngay lập tức.
- **Bắt buộc giả mạo cả TLS Fingerprint Post-Quantum BoringSSL (`internal/auth/claude/utls_transport.go:22-51, 113-180` & `internal/runtime/executor/claude_fingerprint_policy.go`):**
  Ngăn xếp `crypto/tls` chuẩn của Go (cũng như `rustls`/`native-tls` của Rust hay OpenSSL của Node.js) phát ra chữ ký TLS ClientHello (JA3/JA4) hoàn toàn khác với Bun runtime (`Bun/1.5.0` dùng BoringSSL) của Claude Code `2.1.351+`. `CLIProxyAPI` phải nhúng thư viện `refraction-networking/utls` để dựng thủ công gói ClientHello có nhóm trao đổi khóa hậu lượng tử `X25519MLKEM768` (`0x11ec`), thuật toán chữ ký `ML-DSA-65/87/44` (`0x0904..0x0906`), tắt ALPN HTTP/2 trên luồng OAuth để ép HTTP/1.1, và sắp xếp đúng thứ tự từng HTTP header theo byte.
- **Đứt gãy WebSocket & Race Condition trên Codex OAuth (`docs/codex-refresh-recovery.md`, `internal/runtime/executor/codex_websockets_*.go`, Issues `#3530`, `#5545`, PR `#3904`):**
  Để Codex CLI hoạt động đầy đủ, `CLIProxyAPI` phải viết tầng cầu nối WebSocket riêng và hệ thống nhật ký ghi trước ra đĩa (pre-request durable claim journal) để cứu refresh token single-use của OpenAI khỏi bị mất trắng khi proxy crash hoặc hai luồng cùng refresh.
- **Đứt gãy Built-in Tools & Thinking Signatures (`examples/plugin/claude-web-search-router/README.md`, Issue `#370`, PR `#5150`):**
  Công cụ tìm kiếm phía máy chủ `web_search_20250305` / `web_search_20260209` và chữ ký `thinking.signature` liên tục gặp lỗi `400` khi phiên chuyển đổi giữa các tài khoản hoặc nhánh upstream khác nhau, buộc proxy phải bóc tách hoặc xóa các khối thinking cũ (làm giảm chất lượng suy luận của mô hình).
- **Làn sóng khóa tài khoản Antigravity (`docs/antigravity-alignment-plan.md`, Issues `#1015`, `#1637`, `#4696`):** Ghi nhận nhiều trường hợp tài khoản Google bị chặn `403`/`429` khi gọi qua bộ điều phối Antigravity của proxy.

#### 5. `musistudio/claude-code-router` (commit `6b6ca0cbc47398fb95d55cf01cc5734d45da1130`, ~38.6k stars, TypeScript)
- **Kiến trúc:** Bộ định tuyến cục bộ dùng Fastify chuyển đổi yêu cầu từ Claude Code sang các nhà cung cấp mô hình bên thứ ba (DeepSeek, OpenRouter, Gemini, Ollama) theo tác vụ (`default`, `background`, `think`, `longContext`, `webSearch`) (`ccr_README.md`).
- **Chi tiết kỹ thuật đáng chú ý:**
  - `src/utils/claudeConfigHome.ts:7-18`: Chỉ rõ **bẫy `CLAUDE_CONFIG_DIR`** — khi không đặt `CLAUDE_CONFIG_DIR`, tệp trạng thái toàn cục nằm ở `~/.claude.json` (bên ngoài `~/.claude/`), nhưng ngay khi đặt `CLAUDE_CONFIG_DIR=/path/to/dir` (kể cả đặt bằng chính `~/.claude`!), Claude Code chuyển sang tìm `/path/to/dir/.claude.json`. Nếu công cụ quản lý không xử lý khác biệt này, Claude Code sẽ tưởng chưa đăng nhập và chưa onboarding.
  - `src/utils/headerSanitizer.ts`: Khi chuyển tiếp token gói thuê bao (`Authorization: Bearer`), bắt buộc phải xóa sạch header `x-api-key` rỗng hoặc placeholder do client gắn kèm, nếu không upstream sẽ ưu tiên kiểm tra `x-api-key` và trả lỗi xác thực.

#### 6. `Wei-Shaw/claude-relay-service` (commit `71117dda85eb49c218bfc0809dc39451ebe64fac`, ~12.8k stars, Node.js + Redis)
- **Kiến trúc:** Dịch vụ relay đa tài khoản dùng Redis lưu trạng thái sticky session (`src/services/unifiedClaudeScheduler.js:1-260`), hỗ trợ gom nhóm tài khoản Claude OAuth, Claude Console, Bedrock, Codex CLI và Antigravity (`src/services/antigravityClient.js`).
- **Bằng chứng về Sticky Session & Phân loại OAuth bên thứ ba:**
  - `unifiedClaudeScheduler.js` buộc phải ghim cứng (sticky mapping trong Redis theo hash hội thoại/session) một cuộc trò chuyện vào đúng một tài khoản OAuth cho đến khi tài khoản đó chạm `429`; nếu xoay vòng round-robin theo từng request, **100% Anthropic prompt cache bị trượt (cache miss)** làm hạn mức 5h cạn nhanh gấp 5–10 lần, đồng thời gãy `thinking` signature.
  - Dù đã có `claudeCodeHeadersService.js` giả lập `User-Agent` và header hệ thống, người dùng trên Issues `#1093` và `#1199` vẫn báo cáo hiện tượng Anthropic nhận diện traffic qua relay không phải CLI chính chủ, khiến lượng token tiêu thụ bị đẩy sang hạn ngạch `seven_day_oauth_apps` / trừ thẳng vào ví `extra_usage` trả tiền theo token thay vì tính vào gói Pro/Max.

### 2.3. Bảng Tổng hợp Đối chiếu 7 Dự án & Kelpie Hiện tại

| Dự án | Kiến trúc cốt lõi | Hỗ trợ đa phiên đồng thời (khác account)? | Cách đọc Usage đa tài khoản | Xử lý OAuth qua Local Proxy? | Độ an toàn ToS & Bảo toàn tính năng gốc |
| :--- | :--- | :--- | :--- | :--- | :--- |
| **`datlechin/pitboard`** | Global in-place credential swap + OS Vault (DPAPI/Keychain) | Không (1 tài khoản global tại một thời điểm) | HTTP OAuth API (`claude`, `codex`) + Subprocess `agy -p "/usage"` trong temp `HOME`; ngân sách 1% window | Không dùng proxy | Cao; tận dụng được hot-adoption 33s/`mtime` của Claude, nhưng kẹt khi `codex`/`agy` đang mở |
| **`steipete/CodexBar`** | Menu bar monitor + `managedHomePath` cho Codex | Có (với managed Codex homes) | OAuth API + Local server probe + Offline immutable SQLite (`agy`) | Không dùng proxy | Rất cao (chuyên giám sát chỉ-đọc) |
| **`farion1231/cc-switch`** | Direct switch cho Official OAuth + Rust Proxy cho API keys | Không cho Official OAuth | API / Provider status | **Cấm tuyệt đối** cho Claude & Agy OAuth (Red Line) | Cao nhờ tách bạch Official OAuth khỏi Proxy |
| **`lbjlaq/Antigravity-Manager`** | Ghi đè `state.vscdb` + Reverse-engineered `v1internal` Proxy | Chỉ qua Proxy (rủi ro cao) | Cloud Code internal API | Có (giả lập `requestType: "agent"`) | Thấp ở chế độ Proxy (nhiều báo cáo `403`/`429`/`invalid_grant`) |
| **`router-for-me/CLIProxyAPI`** | Go MITM Proxy + `uTLS` BoringSSL PQ + `xxHash64` `cch` signer | Có (chung 1 endpoint proxy) | Theo dõi qua header/API nội bộ | Có (trọng tâm dự án) | Rủi ro cao & dễ vỡ mỗi khi CLI cập nhật seed `cch`, TLS hoặc WebSocket |
| **`musistudio/claude-code-router`** | Fastify Router dịch Anthropic format sang 3rd-party LLMs | Theo cấu hình router | Không chuyên quản lý quota gói OAuth | Chủ yếu định tuyến sang API key bên thứ ba | Phù hợp cho 3rd-party API keys, không dành cho OAuth subscription rotation |
| **`Wei-Shaw/claude-relay-service`** | Node.js + Redis sticky-session OAuth relay | Có (qua gateway key) | Theo dõi qua Redis + upstream headers | Có | Dễ trượt sang `seven_day_oauth_apps` / `extra_usage` nếu lệch attestation |
| **Kelpie (hiện tại)** | Per-session `CLAUDE_CONFIG_DIR` / `CODEX_HOME` + Keyring swap cho `agy` | **Có** cho `claude` & `codex`; Không cho `agy` | Hybrid statusline + OAuth API (`claude`, `codex`) + Cloud Code API Tier 1 / `agy usage` Tier 2 | Không dùng proxy | An toàn ToS cao, nhưng bị phân mảnh `skills`/MCP/history giữa các account homes & chưa switch được trong Chat view |

---

## Mục 3: Cơ chế Kỹ thuật Gốc của 3 CLI (`claude`, `codex`, `agy`) để Đảm bảo ĐỒNG BỘ Tối đa

### 3.1. Claude Code (`claude 2.1.353`)

**Nguồn sơ cấp:** Tài liệu chính thức `https://code.claude.com/docs/en/claude-directory.md`, `authentication.md`, `env-vars.md`, `llm-gateway.md`, `llm-gateway-protocol.md`; kết quả chạy `claude --help`, `claude auth --help` cục bộ; và kiểm chứng từ `pitboard/crates/pitboard-core/src/provider/claude/assumptions.rs`.

1. **`CLAUDE_CONFIG_DIR` cô lập những gì?**
   Khi đặt `CLAUDE_CONFIG_DIR=<dir>`, Claude Code chuyển toàn bộ các thành phần sau vào `<dir>` (`claude-directory.md:18-95`, `env-vars.md`):
   - **Định danh & OAuth:**
     - Tệp `.credentials.json` (trên Windows mặc định dùng file trừ khi bật `CLAUDE_CODE_FORCE_WINDOWS_CREDMAN=1`; trên Linux dùng file).
     - Trên macOS Keychain: tên service tự động đổi theo hậu tố 8 ký tự hex đầu của `SHA-256(UTF8_NFC(CLAUDE_CONFIG_DIR))`, ví dụ `Claude Code-credentials-a1b2c3d4` (`pitboard/.../claude/paths.rs` & `Kelpie/app/src-tauri/src/usage/claude.rs:148-167`).
     - Tệp `.claude.json`: **Lưu ý bẫy đường dẫn** — ở chế độ mặc định (không đặt `CLAUDE_CONFIG_DIR`), tệp này nằm ở `~/.claude.json` (cha của `~/.claude/`), chứa cả `oauthAccount` (thông tin tài khoản), cờ onboarding (`hasCompletedOnboarding`), cache dự án, lẫn **danh sách `mcpServers` cấp user/local**! Khi đặt `CLAUDE_CONFIG_DIR=<dir>`, Claude Code đọc `<dir>/.claude.json` (`claude-code-router/src/utils/claudeConfigHome.ts:7-18`).
   - **Cấu hình, Mở rộng & Tri thức cá nhân:** `settings.json`, `CLAUDE.md`, `skills/`, `rules/`, `agents/`, `commands/`, `plugins/`, `hooks`.
   - **Lịch sử phiên hội thoại:** `projects/<encoded-cwd>/<session-uuid>.jsonl` cùng thư mục con `<session-uuid>/subagents/agent-*.jsonl` (có thể tùy biến tên thư mục dự án qua `CLAUDE_CODE_PROJECT_DIR_NAME` khi `CLAUDE_CONFIG_DIR` được bật, `env-vars.md`).

2. **Tương tác của `ANTHROPIC_BASE_URL`, `ANTHROPIC_API_KEY`, `ANTHROPIC_AUTH_TOKEN` với OAuth Subscription:**
   Theo `authentication.md:274-296` và `llm-gateway.md:63-72`:
   - Thứ tự ưu tiên xác thực từ cao xuống thấp: Cloud Providers (`CLAUDE_CODE_USE_BEDROCK`/`VERTEX`/`FOUNDRY`) → `ANTHROPIC_AUTH_TOKEN` (gửi `Authorization: Bearer`) → `ANTHROPIC_API_KEY` (gửi `X-Api-Key`; trong chế độ non-interactive `-p` luôn ghi đè mọi thứ, trong TUI hỏi xác nhận) → `apiKeyHelper` → `CLAUDE_CODE_OAUTH_TOKEN` (token dài hạn từ `claude setup-token`) → `ANTHROPIC_PROFILE` → OAuth lưu từ `/login`.
   - Nếu đặt `ANTHROPIC_AUTH_TOKEN` hoặc `ANTHROPIC_API_KEY` để trỏ vào local proxy, Claude Code **bỏ qua hoàn toàn** gói thuê bao `claude.ai` đã login. Ngược lại, nếu chỉ đặt `ANTHROPIC_BASE_URL` mà không đặt hai biến kia, Claude Code gửi Bearer token của gói `claude.ai` tới URL đó nhưng **tắt chữ ký `cch` per-request, tắt `Remote Control`, tắt `Organization policy` và tắt mặc định `fine-grained tool streaming`** (`llm-gateway.md:69-76`, `llm-gateway-protocol.md:201-238`, `CLIProxyAPI/.../claude_signing.go:19-24`).

3. **Cờ chính thức `--allow-account-switch` khi resume phiên ở chế độ `-p` (`--print`):**
   Kết quả `claude --help` (dòng 19 trên `claude 2.1.353`) công bố rõ:
   ```text
   --allow-account-switch   When resuming, let your current sign-in continue a session
                            that was started with another account or an API key
                            (only works with --print)
   ```
   Điều này giải thích trực tiếp cơ chế kiểm tra quyền sở hữu phiên khi chạy chế độ headless/SDK (`claude -p --input-format stream-json --output-format stream-json --resume <id>` — chính là chế độ mà Chat View của Kelpie đang dùng trong `app/src/chat/claude-adapter.ts:28-39`): khi có `--allow-account-switch` và thư mục `projects/` được chia sẻ, Claude Code cho phép tiếp tục ngay lập tức cuộc hội thoại đang dở bằng một tài khoản đăng nhập mới.

4. **Chiến lược đồng bộ 100% khi dùng `CLAUDE_CONFIG_DIR` riêng cho từng tài khoản:**
   - **Tạo Directory Junction (Windows `mklink /J` / Win32 reparse point, không cần quyền Admin!) hoặc Symlink (macOS/Linux)** từ `<account_home>/projects`, `skills`, `rules`, `agents`, `commands`, `plugins` trỏ thẳng về thư mục gốc `~/.claude/<folder>`.
   - **Đồng bộ tệp cấu hình đơn lẻ:** Hardlink hoặc auto-sync `settings.json` và `CLAUDE.md` về `~/.claude/`.
   - **Xử lý riêng `<account_home>/.claude.json`:** Không được hardlink tệp này vì nó chứa trường `oauthAccount` riêng của từng tài khoản. Thay vào đó, mỗi khi khởi tạo hoặc đồng bộ, tiến hành **JSON Merge có chọn lọc**: sao chép `mcpServers`, `projects` (cấu hình MCP theo dự án) và `hasCompletedOnboarding: true` từ `~/.claude.json` sang `<account_home>/.claude.json`, nhưng giữ nguyên khóa `oauthAccount` và `userID` của riêng tài khoản đó.

---

### 3.2. OpenAI Codex CLI (`codex-cli 0.179.0` / `openai/codex` commit `1d85c8498f0ec53d9ecc61c38b000ac4c001e604`)

**Nguồn sơ cấp:** Mã nguồn chính thức [`openai/codex`](https://github.com/openai/codex) tại commit `1d85c8498f0ec53d9ecc61c38b000ac4c001e604` (`codex-rs/login/src/storage_file_windows.rs`, `saved_sessions.rs`, `workspace_switching.rs`, `codex-rs/model-provider/src/chatgpt_base_url.rs`, `provider.rs`) và output `codex --help`, `codex login --help`.

1. **`CODEX_HOME` cô lập những gì và chốt chặn cấm Hardlink `auth.json`:**
   - `CODEX_HOME` chứa: `auth.json` (khi `cli_auth_credentials_store = "file"`), `config.toml`, `sessions/YYYY/MM/DD/rollout-*.jsonl`, cơ sở dữ liệu chỉ mục phiên `state_5.sqlite` (và `sqlite/state_5.sqlite`), `skills/`, `memories/`, và ổ cắm `app-server-daemon/`.
   - **Cảnh báo bảo mật từ mã nguồn gốc (`codex-rs/login/src/storage_file_windows.rs:53-58`):**
     Khi ghi token mới vào `auth.json` trên Windows, Codex kiểm tra `GetFileInformationByHandle`:
     ```rust
     if info.nNumberOfLinks > 1 {
         return Err(io::Error::new(
             io::ErrorKind::InvalidInput,
             "atomic credential replacement does not support hard-linked files",
         ));
     }
     ```
     Vì vậy, **`auth.json` tuyệt đối phải là tệp độc lập riêng của từng tài khoản**, không bao giờ được hardlink.
   - **Hỗ trợ đa tài khoản native bên trong `openai/codex` (`codex-rs/login/src/saved_sessions.rs:16-21, 198-205` & `workspace_switching.rs:285-320`):**
     Codex `0.179.0` đã bắt đầu bổ sung cấu trúc `AuthDocument` có mảng `other_sessions` trong `auth.json` và API `POST /accounts/switch-workspace-token`, nhưng hàm `can_add()` hiện **giới hạn cứng tối đa chỉ 2 tài khoản đã lưu** (`MAX_SAVED_SESSIONS` = active + 1 other). Do đó người dùng có 3+ tài khoản Plus/Pro/Team vẫn cần lớp quản lý ngoài của Kelpie.
   - **Cờ `--no-daemon` (`codex --help`):** Codex `0.179.0` có background `app-server` daemon dùng chung trong mỗi `CODEX_HOME`; việc tách `CODEX_HOME` riêng cho mỗi tài khoản (hoặc truyền `--no-daemon` khi cần cô lập tiến trình) giúp hai phiên chạy hai tài khoản song song không bao giờ đụng chung một `app-server` daemon.

2. **`chatgpt` Auth Mode so với `OPENAI_BASE_URL` / Custom `model_providers`:**
   - Khi đăng nhập bằng ChatGPT Plus/Pro/Team (`auth_mode = "chatgpt"`), Codex **không gọi `https://api.openai.com/v1`** mà phân giải qua `ChatgptBaseUrl` sang **`https://chatgpt.com/backend-api/`** (`codex-rs/model-provider/src/chatgpt_base_url.rs:6-27`, đường dẫn suy luận `/codex/responses` qua WebSocket hoặc SSE).
   - Biến môi trường `OPENAI_BASE_URL` chỉ ghi đè provider `"openai"` (luồng Platform API key). Muốn bẻ hướng luồng `chatgpt` OAuth phải sửa khóa ẩn `chatgpt_base_url` trong `config.toml`, và khi URL đích không còn là `https://` thuộc `api.openai.com` hoặc `is_allowed_chatgpt_host(host)`, phương thức `ModelProvider::include_internal_metadata` (`codex-rs/model-provider/src/provider.rs:130-137`) trả về `false`, làm mất metadata công cụ nội bộ. Đồng thời nếu đổi tên `model_provider`, toàn bộ lịch sử trong `state_5.sqlite` bị ẩn khỏi ngăn kéo mặc định (`cc-switch/src-tauri/src/codex_state_db.rs:19-80`).

3. **Chiến lược đồng bộ 100% khi dùng `CODEX_HOME` riêng cho từng tài khoản:**
   - **Cô lập:** `auth.json` (tệp thật độc lập cho từng tài khoản) và `app-server-daemon/`.
   - **Chia sẻ trực tiếp qua Directory Junction (Windows) / Symlink (macOS/Linux):**
     - `<account_home>/sessions` → `~/.codex/sessions`
     - `<account_home>/skills` → `~/.codex/skills`
     - `<account_home>/memories` → `~/.codex/memories`
     - `<account_home>/sqlite` → `~/.codex/sqlite` (và symlink tệp `state_5.sqlite` + `-wal`/`-shm` hoặc cập nhật chỉ mục SQLite khi dùng chung thư mục, lưu ý SQLite WAL hoạt động an toàn trên cùng filesystem cục bộ khi chia sẻ thư mục chứa cả `.sqlite`, `-wal`, `-shm`).
   - **Đồng bộ `config.toml`:** Giữ toàn bộ cấu hình MCP (`[mcp_servers.*]`), model, profiles giống hệt `~/.codex/config.toml`, chỉ đảm bảo khóa `cli_auth_credentials_store = "file"` để token luôn nằm gọn trong `<account_home>/auth.json` mà không tràn vào OS Keyring toàn cục.

---

### 3.3. Google Antigravity (`agy 1.6.1`)

**Nguồn sơ cấp:** Tài liệu chính thức `https://antigravity.google/docs/cli/reference.md`, builtin skill `antigravity_guide/SKILL.md`, kết quả chạy `agy --help`, `agy server --help`, `agy acp --help`, `agy login --help`, `agy usage --help` cục bộ, đối chiếu với `pitboard/crates/pitboard-core/src/provider/agy/{assumptions,document}.rs` và `Antigravity-Manager/src-tauri/src/modules/db.rs`.

1. **Cơ chế Lưu trữ Đăng nhập của `agy` CLI vs Antigravity Desktop IDE:**
   Hai bề mặt này lưu trữ trạng thái ở hai kho khác nhau:
   - **`agy` CLI (`1.6.1`):**
     - **OS Keyring chính:** Service `gemini-cli-oauth` (hoặc service tương ứng của `go-keyring`), account `gemini:antigravity-unified` (và khóa cũ `gemini:antigravity`). **Chi tiết sống còn trên macOS:** Thư viện `go-keyring` mà `agy` sử dụng bọc chuỗi JSON bên dưới tiền tố `go-keyring-base64:<base64_payload>` khi chuỗi vượt ngưỡng hoặc chứa ký tự đặc biệt (`pitboard/.../agy/document.rs:14-42`). Công cụ nào ghi thẳng raw JSON không đúng định dạng hoặc không giải mã tiền tố này sẽ làm lỗi đọc token trên macOS.
     - **Cơ chế Split-Token / File Fallback (Giới hạn 2560-byte của Windows CredMan):** Vì chuỗi OAuth token kèm metadata của Google thường vượt ngưỡng 2560 bytes của Windows Credential Manager, `agy` duy trì **hai tệp dự phòng/ghép mảnh** (`healSplitKeyringToken` trong `pitboard/.../agy/assumptions.rs:20-118`):
       1. `~/.gemini/antigravity-cli/antigravity-oauth-token`
       2. `~/.gemini/jetski-standalone-oauth-token`
       Nếu chỉ tráo keyring + tệp số (1) mà bỏ quên tệp số (2), `agy` có thể "tự chữa lành" (heal) bằng cách lấy mảnh token cũ từ `jetski-standalone-oauth-token` ghi đè ngược lại!
     - **Biến môi trường ép lưu file:** `AGY_CLI_FORCE_FILE_TOKEN_STORAGE=true` buộc `agy` bỏ qua hoàn toàn OS Keyring và chỉ đọc/ghi trên tệp trong `HOME`/`USERPROFILE` (hoặc `--gemini-dir`).
   - **Antigravity Desktop App / IDE:** Lưu trong SQLite `%APPDATA%\Antigravity\User\globalStorage\state.vscdb` (macOS: `~/Library/Application Support/Antigravity/User/globalStorage/state.vscdb`) tại bảng `ItemTable`, khóa `antigravityUnifiedStateSync.oauthToken` (protobuf) cùng tiến trình nền `language_server` (`Antigravity-Manager/.../db.rs:146-245`).

2. **Kiến trúc Shared Local Server của `agy 1.6.1` & Chế độ Cô lập Phiên:**
   Kết quả chạy `agy --help`, `agy server --help` và `agy acp --help` trên máy cho thấy hai cơ chế cực kỳ quan trọng mà mọi trình quản lý tài khoản phải tính đến:
   - **Mặc định `agy` kết nối vào một tiến trình máy chủ cục bộ dùng chung (`agy server`):**
     ```text
     --no-server   Run standalone without connecting to or starting a local server
     agy server [start | status | stop | restart | run]
     ```
     Nếu `agy server` đang chạy ngầm trong RAM dưới Tài khoản A, việc tráo token trong OS Keyring sang Tài khoản B **sẽ không đổi tài khoản của các cửa sổ `agy` mới** nếu chúng vẫn attach vào `agy server` cũ — thậm chí server cũ còn có thể flush token A xuống đè lại keyring! Để đổi tài khoản dứt điểm cho `agy` TUI, cần gọi `agy server restart` (khi đổi global) hoặc khởi chạy phiên cô lập với `--no-server`.
   - **`agy acp` (chế độ Chat View của Kelpie qua giao thức ACP) hỗ trợ cờ cô lập chính thức (`agy acp --help`):**
     ```text
     --app-data-dir <dir>      Override app data directory
     --gemini-dir <dir>        Override .gemini directory
     --process-per-session     Spawn a dedicated process per ACP session
     ```
     Kết hợp `--no-server` / `--process-per-session` với `--gemini-dir=<account_gemini_dir>` và `AGY_CLI_FORCE_FILE_TOKEN_STORAGE=true` (trong đó thư mục `config/` chứa MCP/skills/plugins bên trong `<account_gemini_dir>` được junction về `~/.gemini/antigravity-cli/config`, tương tự phát hiện từ `cc-switch/docs/agy-integration-zh.md:64`) mở ra khả năng **cô lập tài khoản theo từng phiên cho cả `agy` mà không đụng chạm tới OS Keyring toàn cục hay Antigravity Desktop IDE!**

3. **Tại sao `agy` hoàn toàn không tương thích với HTTP API Proxy cho Google OAuth?**
   Theo tài liệu chính thức `https://antigravity.google/docs/cli/reference.md` (mục `Gateway Configuration`):
   - `agy` chỉ cho phép đổi endpoint qua nhóm cấu hình `gateway.enabled`, `gateway.endpoint`, `gateway.wireFormat` (`genai` hoặc `openai`) và `gateway.authMethod` (`bearer`, `api-key`, `header`, `external`, `none`).
   - Tài liệu chính thức ghi rõ: **Khi `gateway.enabled` được bật, xác thực Google OAuth bị vô hiệu hóa hoàn toàn.** Không tồn tại bất kỳ biến môi trường hợp lệ nào cho phép giữ Google OAuth subscription của Antigravity mà bẻ hướng sang một local HTTP proxy.

---

## Mục 4: Đánh giá Chuyên sâu — "Có nên thiết kế API Proxy trung gian không?"

### 4.1. Bảng Cân đong Kỹ thuật Đa chiều (Dựa trên Bằng chứng Sơ cấp)

| Tiêu chí đánh giá | Phương án 1: Local OAuth-Pooling API Proxy (MITM giữa CLI và Upstream) | Phương án 2: Profile-Isolated Vault + Shared Config/History Junctions + Zero-Touch Usage Poller + Seamless Switch |
| :--- | :--- | :--- |
| **1. Tương thích giao thức & Tính năng gốc** | **Kém & Dễ gãy:**<br>• **Claude:** Mất `Remote Control` (`env-vars.md:145`), tắt mặc định `fine-grained tool streaming` (`llm-gateway-protocol.md:235`), mất `Organization policy`, lỗi `thinking` signature (`bound to a different conversation`) và `web_search` khi failover giữa chừng (`CLIProxyAPI` `#370`, `#5150`).<br>• **Codex:** Phải proxy cả stateful duplex WebSockets (`responses_websocket.rs`), mất `include_internal_metadata` nếu không phải `https://chatgpt.com` (`provider.rs:130`), hỏng `previous_response_id` & `encrypted_content` khi đổi account giữa phiên.<br>• **Antigravity:** Bật `gateway.enabled` làm tắt luôn Google OAuth (`cli/reference.md`); giả lập `v1internal` tốn công dịch ngược toàn bộ protobuf/JSON envelope. | **100% Bản địa (Zero Degradation):**<br>• Cả 3 CLI nói chuyện trực tiếp với máy chủ gốc bằng chính binary, giao thức (HTTP/2, HTTP/1.1, WebSocket, gRPC/local server) và bộ công cụ nội bộ của nhà sản xuất.<br>• Mọi bản cập nhật tính năng mới của `claude`, `codex`, `agy` hoạt động ngay lập tức mà không cần cập nhật Kelpie. |
| **2. Rủi ro ToS, Attestation & Khóa tài khoản** | **Rủi ro RẤT CAO:**<br>• **Claude:** Đặt `ANTHROPIC_BASE_URL` làm CLI tắt chữ ký `cch` (`xxHash64` seed `0x4D659218E32A3268`, `claude_signing.go:19-24`) và lệch chữ ký TLS Post-Quantum BoringSSL (`X25519MLKEM768` + `ML-DSA`, `utls_transport.go:22-51`) → bị tính vào `seven_day_oauth_apps` / `extra_usage` hoặc khóa tài khoản (`claude-relay-service` `#1093`, `#1199`).<br>• **Antigravity:** Làn sóng `403 Forbidden`, `429` và thu hồi token trên `CLIProxyAPI` (`#1015`, `#1637`, `#4696`) và `Antigravity-Manager` (`#649`, `#1883`, `#4238`). | **An toàn tối đa:**<br>• Không mạo danh TLS, không can thiệp hay giả tạo chữ ký `cch`, không sửa đổi system prompt.<br>• Tuân thủ đúng lằn ranh đỏ mà `cc-switch` và `pitboard` áp dụng: mỗi phiên chạy chính binary CLI gốc với token do chính lệnh `login` của CLI đó cấp. |
| **3. Hiệu quả Prompt Cache & Chi phí Quota** | **Dễ gây lãng phí quota nghiêm trọng:**<br>• Nếu xoay tài khoản theo từng request, cache phía server của tài khoản mới bằng 0 → mỗi lượt gửi lại toàn bộ ngữ cảnh hàng chục nghìn uncached input tokens, đốt sạch quota 5h nhanh gấp nhiều lần. Muốn giữ cache vẫn buộc phải ghim cố định 1 phiên = 1 tài khoản (sticky session) cho tới khi chạm `429` — tức là **không khác gì chuyển phiên khi chạm hạn mức**! | **Tối ưu Prompt Cache tự nhiên:**<br>• Mỗi phiên giữ nguyên một tài khoản xuyên suốt vòng đời cache; chỉ chuyển tài khoản khi người dùng chủ động chọn hoặc khi chạm ngưỡng cạn quota (ví dụ `LimitBanner` / auto-failover khi gặp rate-limit). |
| **4. Trải nghiệm lệnh nội bộ (`/usage`, `/status`, `/login`) & Mở ngoài Kelpie** | **Lệch lạc trạng thái:**<br>• Gõ `/usage` hay `/status` bên trong CLI sẽ báo lỗi hoặc hiển thị sai tài khoản vì CLI đang nhìn vào dummy token / local URL.<br>• Lịch sử Codex bị tách sang ngăn `model_provider` riêng (`codex_state_db.rs`); mở `claude` / `codex` ở terminal ngoài Kelpie không dùng được khi Kelpie tắt. | **Đồng bộ hoàn hảo trong và ngoài Kelpie:**<br>• `/usage`, `/status`, `/context`, `/fast` trong TUI hiển thị đúng 100% hạn mức thật của tài khoản đang gắn với phiên đó.<br>• Nhờ chia sẻ `projects/` và `sessions/` + tùy chọn đồng bộ tài khoản mặc định, mở CLI ngoài Kelpie vẫn thấy đầy đủ mọi cuộc hội thoại, skills và MCP. |

### 4.2. Kết luận Kiến trúc Dứt khoát

1. **Tuyệt đối KHÔNG xây dựng API Proxy trung gian để gom hoặc xoay vòng các tài khoản OAuth Subscription của `claude`, `codex` và `agy`.** Lợi ích duy nhất mà người dùng kỳ vọng ở Proxy ("đang chat dở chạm limit thì tự động nối tiếp sang tài khoản khác không mất mạch và không mất config/history") hoàn toàn đạt được **sạch sẽ, an toàn và mượt hơn** bằng cơ chế **Shared-State Profile Vault + In-Place Session Resume/Reload** ngay trong Kelpie.
2. **Khi nào Local Router mới có ý nghĩa?** Chỉ khi người dùng dùng **API Key trả tiền theo token của các nhà cung cấp bên thứ ba** (OpenRouter, DeepSeek, Bedrock, Vertex, Ollama) muốn định tuyến theo model. Ngay cả trong trường hợp đó, nó cũng phải là một tính năng tách biệt hoàn toàn với hệ thống OAuth Multi-Account, giống hệt cách `cc-switch` tách Official Login khỏi Proxy Service.

---

## Mục 5: Đối chiếu Hiện trạng của Kelpie & Thiết kế Nâng cấp Đề xuất

### 5.1. Những Nền tảng Rất Mạnh mà Kelpie Đã Có Sẵn

Qua khảo sát trực tiếp mã nguồn Kelpie, hệ thống hiện tại đã đi đúng hướng về mặt an toàn và có sẵn nhiều mảnh ghép quý giá:

1. **Cô lập đa tài khoản song song cho `claude` và `codex` (`app/src-tauri/src/accounts.rs:1-145`, `app/src/lib/accounts.ts:75-115`):**
   - Lưu từng tài khoản phụ tại `<data_dir>/accounts/<agent>/<id>` (đánh dấu bằng tệp `.kelpie-account`) và truyền `CLAUDE_CONFIG_DIR` hoặc `CODEX_HOME` vào biến môi trường của phiên (`homeEnv` tại `accounts.ts:78-84`), cho phép hai pane trong Kelpie chạy đồng thời hai tài khoản Claude/Codex khác nhau.
2. **Cơ chế Slot Swap vào OS Keyring cho `agy` và `devin` (`app/src-tauri/src/account_swap.rs:70-195`):**
   - Đã có vault lưu snapshot từng slot dưới `<data_dir>/accounts/<agent>/<id>/slot.json`, hàm `ensure_active` tự phát hiện khi người dùng đăng nhập tài khoản khác bên ngoài (`adopt_live_change`) và bảo vệ compare-before-write.
3. **Bộ đọc Usage Đa Tài khoản Song song & Chống `429` (`app/src-tauri/src/usage.rs:479-507`, `usage/claude.rs`, `usage/agy.rs`, `app/src/lib/quota-cache.ts`):**
   - Lệnh IPC `usage_fetch_account` đã đọc được hạn mức của cả các tài khoản không active.
   - `usage/claude.rs:1-120` đã kết hợp cực tốt dữ liệu thực từ Claude Code status-line (0 network call) với `/api/oauth/usage` (cache đĩa 3 phút, tôn trọng `429 Retry-After` lên tới 1 giờ).
   - `usage/agy.rs:28-57, 175-245` đã có **Tier 1 gọi thẳng Cloud Code Assist API (`fetchAvailableModels`)** lấy hạn mức từng nhóm model + thời điểm reset mà không cần spawn CLI, chỉ fallback sang Tier 2 (`agy usage --json`) khi cần.
4. **Tự động chọn tài khoản còn nhiều quota nhất (`autoPickAccount` tại `accounts.ts:183-218`) và thanh gợi ý đổi tài khoản 1-click khi chạm limit (`app/src/components/limit-banner.tsx:1-154`):**
   - Khi một phiên bị chặn rate limit, `LimitBanner` đã tự quét `bestSwitchAccount` để hiện nút `"Switch to <Account> (XX% left)"`.

---

### 5.2. Năm Điểm Nghẽn Cụ thể Khiến Người dùng Thấy "Switch Qua Lại Khá Bất Tiện"

Đối chiếu mã nguồn Kelpie với cơ chế gốc của 3 CLI ở Mục 3, nguyên nhân trực tiếp gây ra trải nghiệm bất tiện nằm ở **5 điểm nghẽn** sau:

1. **Điểm nghẽn 1 — Phân mảnh Cấu hình, Skills, Plugins, MCP và Lịch sử giữa các Account Homes (`app/src-tauri/src/accounts.rs:95-110, 359-388`):**
   - Khi tạo tài khoản mới, `copy_config_from` chỉ chép tĩnh một lần duy nhất 2 tệp `settings.json` + `CLAUDE.md` (cho Claude) hoặc `config.toml` (cho Codex).
   - Toàn bộ `skills/`, `rules/`, `agents/`, `plugins/`, `memories/`, cấu hình MCP cá nhân nằm trong `~/.claude.json` (`mcpServers`), và toàn bộ thư mục lịch sử `projects/` / `sessions/` **bị tách rời thành các ốc đảo riêng**. Mỗi khi người dùng cài thêm một MCP hay skill ở tài khoản Default, các tài khoản phụ đều không có (phải vào modal bấm nút *"Copy settings"* thủ công ở `accounts-modal.tsx:180-192`, mà nút này hiện cũng chưa chép `skills/`, `plugins/` hay `.claude.json` MCP!). Trong terminal, gõ `claude --resume` hay `codex resume` cũng chỉ thấy các cuộc hội thoại của riêng tài khoản đó.

2. **Điểm nghẽn 2 — Cấm Switch Tài khoản trong Chat View & Từ chối Phiên Chưa Có `agent_session_id` (`app/src/lib/accounts.ts:355-376`):**
   - Hàm `switchRefusal` tại dòng `357` chặn cứng:
     `if (s.chat) return t("A chat view session cannot change account: open it in the terminal first.");`
   - Người dùng đang làm việc trong giao diện Chat hiện đại của Kelpie khi hết quota buộc phải: chuyển từ Chat sang Terminal → mở menu đổi tài khoản → xác nhận hộp thoại → đợi kill/copy/restart → chuyển ngược từ Terminal về lại Chat! Ngoài ra, nếu phiên vừa mở chưa kịp ghi `agent_session_id`, nút switch cũng bị khóa.

3. **Điểm nghẽn 3 — Quy trình Switch Giữa Phiên Còn Nặng Nề (Hộp thoại Confirm + Chép tay hàng nghìn tệp Transcript + Thiếu `state_5.sqlite` của Codex) (`app/src/lib/accounts.ts:378-420`, `app/src-tauri/src/accounts.rs:425-496`):**
   - Mỗi lần đổi tài khoản cho một phiên terminal đang mở, Kelpie bật hộp thoại modal `confirmDialog` bắt xác nhận, sau đó gọi `transcript_move` quét và sao chép vật lý từng tệp `.jsonl` (tối đa 2.000 tệp subagents) sang thư mục tài khoản đích rồi mới `session.set_env_restart`.
   - Với **Codex `0.168+` → `0.179.0`**, `transcript_move` chỉ chép tệp `rollout-*.jsonl` trong `sessions/YYYY/MM/DD/` mà chưa cập nhật bảng `threads` trong `state_5.sqlite`, khiến danh sách resume trong Codex TUI có thể thiếu tiêu đề/metadata của phiên vừa chuyển.

4. **Điểm nghẽn 4 — Xung đột `agy server`, Thiếu Split-Token `jetski-standalone-oauth-token`, Tiền tố macOS `go-keyring-base64:` và Rủi ro `with_borrowed_live` (`app/src-tauri/src/account_swap.rs:73-139, 475-535`):**
   - `AgyLiveStore` hiện mới đọc/ghi keyring `gemini:antigravity-unified` và một tệp `~/.gemini/antigravity-cli/antigravity-oauth-token`, chưa xử lý tệp mảnh thứ hai `~/.gemini/jetski-standalone-oauth-token` (khi Windows CredMan tràn 2560B) và chưa xử lý tiền tố `go-keyring-base64:` trên macOS.
   - Khi đổi slot `agy`, Kelpie chưa gọi `agy server restart` (hoặc truyền `--no-server`), dẫn tới việc `agy 1.6.1` gắn vào local server cũ đang giữ token cũ trong RAM.
   - Ở Tier 2 quota fallback (`usage/agy.rs:208-235`), hàm `with_borrowed_live` tạm thời **ghi đè token của tài khoản parked thẳng vào OS Keyring thật của máy** để chạy `agy usage --json` rồi mới khôi phục lại — nếu đúng giây đó một tiến trình `agy` đang chạy đọc hoặc ghi keyring thì sẽ xảy ra race condition tráo nhầm tài khoản sống.

5. **Điểm nghẽn 5 — Lệch Trạng thái khi Mở CLI Bên ngoài Kelpie:**
   - Vì các tài khoản phụ của `claude` và `codex` nằm trong `<data_dir>/accounts/...`, khi người dùng chọn Tài khoản #2 làm mặc định trong Kelpie rồi mở một cửa sổ Windows Terminal / VS Code tích hợp bên ngoài và gõ `claude` hoặc `codex`, terminal bên ngoài vẫn chạy vào `~/.claude` / `~/.codex` (Tài khoản Default đã cạn quota) và không thấy lịch sử các phiên đã chạy bằng Tài khoản #2 trong Kelpie.

---

### 5.3. Kiến trúc Đề xuất Nối tiếp vào Kelpie (Lộ trình 3 Giai đoạn, Không Cần API Proxy)

Kiến trúc dưới đây giữ trọn vẹn phân tách quyền sở hữu `kelpied` / Tauri Bridge / SolidJS của Kelpie (`AGENTS.md`) và nâng cấp trực tiếp trên `accounts.rs`, `account_swap.rs`, `usage/agy.rs`, `accounts.ts`, `mode-switch.ts`:

```
~/.claude  (Canonical Shared State: projects/, skills/, rules/, agents/, plugins/, settings.json, CLAUDE.md)
   ▲
   │  Directory Junctions (Win) / Symlinks (macOS) + Selective .claude.json MCP Merge
   ├── <kelpie_data>/accounts/claude/<acc_1>/  ──► Chỉ cô lập: .credentials.json + .claude.json[oauthAccount]
   └── <kelpie_data>/accounts/claude/<acc_2>/  ──► Chỉ cô lập: .credentials.json + .claude.json[oauthAccount]

~/.codex   (Canonical Shared State: sessions/, sqlite/ + state_5.sqlite, skills/, memories/)
   ▲
   │  Directory Junctions (Win) / Symlinks (macOS) + Synced config.toml (cli_auth_credentials_store="file")
   ├── <kelpie_data>/accounts/codex/<acc_1>/   ──► Chỉ cô lập: auth.json (tệp độc lập, KHÔNG hardlink) + app-server-daemon/
   └── <kelpie_data>/accounts/codex/<acc_2>/   ──► Chỉ cô lập: auth.json (tệp độc lập, KHÔNG hardlink) + app-server-daemon/
```

#### Giai đoạn 1: Thống nhất Không gian Cấu hình & Lịch sử ("Shared-State Profile Homes")
1. **Với Claude (`app/src-tauri/src/accounts.rs`):**
   - Khi tạo hoặc khởi chạy một account home `<data>/accounts/claude/<id>`, tự động gắn **Directory Junction** trên Windows (`junction` / Win32 `FSCTL_SET_REPARSE_POINT`, hoạt động với tài khoản user thường không cần Developer Mode hay Admin) và **Symlink** trên Unix từ `<account_home>/{projects, skills, rules, agents, commands, plugins}` trỏ thẳng về `~/.claude/{...}`.
   - Liên kết hoặc tự động đồng bộ `settings.json` và `CLAUDE.md` từ `~/.claude/` trước mỗi lần spawn phiên.
   - Viết hàm `sync_claude_json_config(&canonical_claude_json, &account_claude_json)` hợp nhất các khóa cấu hình dùng chung (`mcpServers`, `projects[*].mcpServers`, `hasCompletedOnboarding: true`, theme/editor prefs) từ `~/.claude.json` sang `<account_home>/.claude.json` mà vẫn bảo toàn tuyệt đối `oauthAccount` riêng của tài khoản đó.
   - **Hệ quả tức thì:** Mọi tài khoản Claude dùng chung 100% skills, plugins, rules, MCP và thấy chung một kho lịch sử `projects/`! Không bao giờ còn cần chép tay 2.000 tệp qua `transcript_move` khi đổi tài khoản, và mở `claude --resume` ở ngoài Kelpie cũng thấy ngay mọi cuộc hội thoại đã chạy dưới bất kỳ tài khoản phụ nào.
2. **Với Codex (`app/src-tauri/src/accounts.rs`):**
   - Gắn Directory Junction / Symlink cho `<account_home>/{sessions, sqlite, skills, memories}` trỏ về `~/.codex/{...}` (cùng liên kết `state_5.sqlite` hoặc đồng bộ dòng thread trong `state_5.sqlite` nếu hệ điều hành không cho symlink tệp đơn lẻ trên Windows không bật Developer Mode).
   - Giữ `<account_home>/auth.json` là **tệp vật lý độc lập** (tuân thủ kiểm tra `nNumberOfLinks == 1` trong `storage_file_windows.rs:53`) và tự động đồng bộ `config.toml` từ `~/.codex/config.toml` (ép `cli_auth_credentials_store = "file"`).

#### Giai đoạn 2: Chuyển Tài khoản Tức thì trong cả Chat View lẫn Terminal View (1-Click Seamless Switch)
1. **Mở khóa Switch Account trực tiếp trong Chat View (`app/src/chat/mode-switch.ts` & `app/src/lib/accounts.ts`):**
   - Gỡ bỏ rào cản `if (s.chat) return ...` trong `switchRefusal` (`accounts.ts:357`).
   - Mở rộng hàm `replaceChat` / `reloadChatSession` đã có sẵn tại `app/src/chat/mode-switch.ts:340-431` để nhận thêm `env` của tài khoản đích (`nextAccountEnv`).
   - Trong `app/src/chat/claude-adapter.ts:28-39` (`claudeArgs`), bổ sung cờ **`--allow-account-switch`** khi có `resumeId` (`claude -p ... --resume <id> --allow-account-switch`).
   - Khi người dùng bấm `"Switch to Work (82% left)"` trên `LimitBanner` hoặc chọn tài khoản mới từ chip trên thanh header của Chat View:
     - Nếu agent đang `idle` (ví dụ vừa dừng lại do chạm rate limit!): **không bật bất kỳ hộp thoại `confirmDialog` nào** (chỉ hỏi confirm khi `busy` đang sinh dở câu trả lời).
     - `reloadChatSession` đóng nhẹ nhàng tiến trình cũ và spawn lại ngay trong cùng pane với `CLAUDE_CONFIG_DIR` / `CODEX_HOME` mới, nối tiếp mượt mà cùng `conversationId` trong < 1 giây mà không mất giao diện Chat!
   - Với phiên chưa có hội thoại (`!conv`): cho phép đổi tài khoản ngay lập tức bằng cách khởi động lại phiên trắng dưới biến môi trường tài khoản mới thay vì báo lỗi từ chối.
2. **Tùy chọn Chuyển Tự động khi Chạm Hạn mức (Opt-in Auto-Rotate on Rate Limit):**
   - Vì Kelpie đã nhận diện chính xác trạng thái chạm quota trong `LimitBanner` (`app/src/components/limit-banner.tsx`) và `autoPickAccount` (`accounts.ts:183`), có thể thêm một tùy chọn gọn trong `Settings → Accounts`: *"Automatically switch idle sessions when an account hits its usage limit"* (kèm cooldown 5 phút chống ping-pong tương tự `SETTLING_SECONDS = 300` của Pitboard).

#### Giai đoạn 3: Chuẩn hóa `agy 1.6.1` (Zero-Touch Polling, Split-Token & Cô lập Phiên)
1. **Loại bỏ hoàn toàn `with_borrowed_live` khi đọc quota Tier 2 (`app/src-tauri/src/usage/agy.rs:208-235`):**
   - Thay vì mượn và ghi đè OS Keyring thật, khi Tier 1 (`fetchAvailableModels`) cần fallback sang Tier 2 (`agy usage --json`) cho tài khoản parked, chạy `agy --no-server usage --json` với `USERPROFILE`/`HOME` trỏ vào một thư mục tạm riêng dưới `<data_dir>/tmp/agy-probe-<id>` cùng `AGY_CLI_FORCE_FILE_TOKEN_STORAGE=true` (học từ `pitboard/provider/agy/run.rs:34-121`). Không bao giờ chạm vào OS Keyring thật khi poll nền.
2. **Hoàn thiện `AgyLiveStore` & Xử lý `agy server` (`app/src-tauri/src/account_swap.rs:73-139`):**
   - Đọc/ghi/xóa đầy đủ cả hai tệp fallback `~/.gemini/antigravity-cli/antigravity-oauth-token` **và** `~/.gemini/jetski-standalone-oauth-token`, đồng thời giải mã/mã hóa đúng tiền tố `go-keyring-base64:` trên macOS.
   - Sau khi swap slot `agy` toàn cục (hoặc trước khi spawn phiên `agy` mới sau một lần swap), gọi `agy server restart` (hoặc truyền `--no-server` cho phiên TUI / `--process-per-session --gemini-dir=<account_dir>` + `AGY_CLI_FORCE_FILE_TOKEN_STORAGE=true` cho `agy acp`) để đảm bảo tiến trình mới luôn nhận đúng tài khoản vừa chọn mà không bị `agy server` cũ giữ chân.
3. **Đồng bộ Tùy chọn với Terminal Bên ngoài Kelpie ("Sync Default Global Login"):**
   - Với người dùng thường xuyên mở thêm `claude` / `codex` ở terminal ngoài Kelpie, có thể cung cấp nút *"Set as system default"* (áp dụng kỹ thuật khóa `.oauth_refresh.lock` + splice 7 khóa OAuth của Pitboard cho `~/.claude` hoặc atomic write cho `~/.codex/auth.json` khi không có tiến trình ngoài giữ khóa), trong khi các phiên bên trong Kelpie vẫn giữ nguyên ưu thế chạy đa tài khoản song song qua `CLAUDE_CONFIG_DIR` và `CODEX_HOME`.

---

## Danh mục Nguồn Sơ cấp Đã Thẩm định

1. **Mã nguồn `datlechin/pitboard`** (commit `471eb68a2dbb9d46192a7d7d0e64c7ead821f169`):
   - `README.md`, `Cargo.toml`, `ARCHITECTURE.md` (dòng `1-1021`)
   - `crates/pitboard-core/src/lock.rs` (`27-46`), `store/vault.rs` (`14-89`), `statusline.rs` (`1-250`)
   - `crates/pitboard-core/src/usage/{mod.rs, budget.rs, pace.rs}`
   - `crates/pitboard-core/src/duty/{cadence.rs, autoswitch.rs}`
   - `crates/pitboard-core/src/provider/claude/{api.rs, assumptions.rs, credman.rs, engine.rs, live.rs, paths.rs, slot.rs, warm.rs}`
   - `crates/pitboard-core/src/provider/codex/{api.rs, assumptions.rs, engine.rs, holders.rs}`
   - `crates/pitboard-core/src/provider/agy/{assumptions.rs, document.rs, engine.rs, holders.rs, live.rs, paths.rs, run.rs}`
2. **Mã nguồn Nhóm Account Switchers & Usage Monitors:**
   - `steipete/CodexBar` (commit `1a9a8cba8b445d351b10a263bbe7317e8b0cd486`): `Sources/CodexBarCore/CodexManagedAccounts.swift`, `Providers/Antigravity/AntigravityLocalSQLite.swift`, `AntigravityStatusProbe.swift`.
   - `farion1231/cc-switch` (commit `8cb37ad549afa472501cd595aa4ee5f28612dde7`): `src-tauri/src/codex_state_db.rs`, `src-tauri/src/claude_account.rs`, `docs/agy-integration-zh.md`, `docs/agy-route-stack-design-zh.md`, `docs/guides/codex-unified-session-history-guide-en.md`, `docs/user-manual/en/2-providers/2.2-switch.md`, `4-proxy/{4.1-service.md, 4.3-failover.md}`.
   - `lbjlaq/Antigravity-Manager` (commit `768b1eefcfb9b1d934a43e9295062c9731157f2c`): `src-tauri/src/modules/db.rs`, `src-tauri/src/modules/auto_switch.rs`, `docs/JEIKL_ANTIGRAVITY_CLIENT_CAPTURE.md`, `docs/proxy-invalid-grant.md`, Issues `#649`, `#655`, `#1883`, `#4238`.
3. **Mã nguồn Nhóm Local API Proxy / OAuth Pool / Routers:**
   - `router-for-me/CLIProxyAPI` (commit `bdfbde680ea9ab11d8d8565cf4dc451234caea05`): `internal/runtime/executor/claude_signing.go`, `claude_fingerprint_policy.go`, `internal/auth/claude/utls_transport.go`, `docs/codex-refresh-recovery.md`, `docs/antigravity-alignment-plan.md`, `examples/plugin/claude-web-search-router/README.md`, Issues `#370`, `#1015`, `#1637`, `#3530`, `#4696`, `#5545`, PRs `#3904`, `#5150`.
   - `musistudio/claude-code-router` (commit `6b6ca0cbc47398fb95d55cf01cc5734d45da1130`): `src/utils/claudeConfigHome.ts`, `claudeAuthMode.ts`, `claudeEnv.ts`, `headerSanitizer.ts`, `retryPolicy.ts`.
   - `Wei-Shaw/claude-relay-service` (commit `71117dda85eb49c218bfc0809dc39451ebe64fac`): `src/services/claudeCodeHeadersService.js`, `unifiedClaudeScheduler.js`, `antigravityClient.js`, `src/validators/claudeCodeValidator.js`, `codexCliValidator.js`, Issues `#1093`, `#1199`.
4. **Mã nguồn, Tài liệu Chính thức & CLI Cục bộ của 3 Công cụ:**
   - **Claude Code (`2.1.353`):** `claude --help`, `claude auth --help`; `https://code.claude.com/docs/en/claude-directory.md`, `authentication.md`, `env-vars.md`, `gateways.md`, `llm-gateway.md`, `llm-gateway-protocol.md`.
   - **OpenAI Codex (`0.179.0` & `openai/codex` commit `1d85c8498f0ec53d9ecc61c38b000ac4c001e604`):** `codex --help`, `codex login --help`; `codex-rs/login/src/{storage_file_windows.rs, saved_accounts.rs, saved_sessions.rs, workspace_switching.rs}`, `codex-rs/model-provider/src/{chatgpt_base_url.rs, provider.rs, model_provider_defaults.rs}`, `codex-rs/codex-api/src/endpoint/responses_websocket.rs`.
   - **Google Antigravity (`agy 1.6.1`):** `agy --help`, `agy server --help`, `agy acp --help`, `agy login --help`, `agy usage --help`; `https://antigravity.google/docs/cli/reference.md`; builtin skill `antigravity_guide/SKILL.md`.
5. **Mã nguồn Kelpie (`D:\Works\Kelpie`):**
   - `app/src-tauri/src/accounts.rs` (`1-1056`), `app/src-tauri/src/account_swap.rs` (`1-1408`), `app/src-tauri/src/usage.rs` (`1-604`), `app/src-tauri/src/usage/claude.rs` (`1-480`), `app/src-tauri/src/usage/agy.rs` (`1-485`)
   - `app/src/lib/accounts.ts` (`1-667`), `app/src/lib/agents.ts` (`1-107`), `app/src/lib/quota-cache.ts` (`1-101`), `app/src/lib/quota.ts` (`1-169`)
   - `app/src/chat/mode-switch.ts` (`1-431`), `app/src/chat/claude-adapter.ts` (`1-60`), `app/src/chat/codex-adapter.ts` (`1-60`)
   - `app/src/components/accounts-modal.tsx` (`1-248`), `app/src/components/settings/account-settings.tsx` (`1-381`), `app/src/components/limit-banner.tsx` (`1-154`), `app/src/components/usage-meter.tsx` (`1-761`).


---

## Mục 6: Kiểm toán 19 Lỗi Nghẽn Đồng bộ & Bằng chứng Thực nghiệm Multi-Session trên `kelpied`

Bên cạnh việc khảo sát các nguồn sơ cấp bên ngoài, hai đợt kiểm định độc lập đã được thực hiện trực tiếp trên Kelpie:
1. **Kiểm toán mã nguồn toàn diện 4 tầng** ([audit-261220-1255-account-sync-bottlenecks.md](file:///D:/Works/Kelpie/plans/reports/audit-261220-1255-account-sync-bottlenecks.md)) — phát hiện **19 lỗi và điểm nghẽn đồng bộ (7 CRITICAL, 9 HIGH, 3 MEDIUM)**.
2. **Kiểm thử thực nghiệm đa phiên (Live Multi-Session Testing)** trên một tiến trình `kelpied.exe` cô lập 100% (`KELPIE_ENDPOINT=kelpie-test-acct-sync`, `KELPIE_E2E=1`, `KELPIE_DATA_DIR` & `KELPIE_ACCOUNTS_LIVE_DIR` tách biệt hoàn toàn) ([tester-261220-1255-live-session-account-tests.md](file:///D:/Works/Kelpie/plans/reports/tester-261220-1255-live-session-account-tests.md)).

### 6.1. Bảy Lỗi Mức CRITICAL Đã Chứng minh Bằng Mã nguồn & Thực nghiệm RPC

| Mã lỗi | Mô tả lỗi & Nguyên nhân gốc (`file:line`) | Bằng chứng Thực nghiệm trên `kelpied` Cô lập |
| :--- | :--- | :--- |
| **F-01** | **`switchSessionAccount` giết chết session `agy` / `devin` / `omp` và bỏ rơi không khôi phục:** Frontend (`app/src/lib/accounts.ts:317-335`) gọi `session.kill` trước rồi gọi `session.set_env_restart` với `{ KELPIE_ACCOUNT: ... }`, trong khi `Daemon::set_env_restart` (`crates/kelpied/src/daemon/session_rpc.rs:88-105`) chỉ chấp nhận `Entry::Term` của `"claude"` và `"codex"`. Thậm chí `switchRefusal` (`accounts.ts:288`) cho lọt cả `agy` ở chế độ Chat View (`!isSwapAgent(s.kind)`). | **Đã tái hiện trực tiếp (Kịch bản 2A, 2B, 2C):** Gọi `session.kill` → `session.set_env_restart` trên `agy` trả về `{"error":{"message":"agy sessions have no account to switch"}}` (và `"only terminal sessions can change account"` với `agy` ACP Chat). Session bị bỏ rơi ở `alive: false, status: "exited"`, nhãn `env.KELPIE_ACCOUNT` vẫn kẹt ở `"acc1"` lệch với live credential `"acc2"`. |
| **F-02** | **Nhảy nhầm tài khoản & mất trắng ngữ cảnh của phiên Default Account (`s.env = {}`) khi Mode-Switch / Reload Chat:** `ownEnv(s)` (`app/src/chat/mode-switch.ts:66`) trả về `undefined` khi `s.env` rỗng. Khi user đổi Active Account sang Account B, `doSwitchToTerminal` (`mode-switch.ts:294`) và `replaceChat` (`mode-switch.ts:346`) dùng `ownEnv(s) ?? profileLaunch.env` → ép phiên Default cũ nhảy sang Account B, làm `--resume <conv>` không tìm thấy transcript! | **Đã kiểm chứng hành vi `resume_for` (Kịch bản 2D-2):** Khi `claude` restart sang thư mục tài khoản chưa có `<uuid>.jsonl`, `daemon.rs:599` âm thầm hạ cờ từ `--resume <id>` xuống `--session-id <id>`, mở hội thoại rỗng mới làm mất sạch ngữ cảnh; còn `codex` (`daemon.rs:608`) truyền cứng `codex resume <id>` gây lỗi khởi động CLI. |
| **F-03** | **Mất 100% User MCP Servers của Claude Code và bỏ rơi Skills / Plugins / `AGENTS.md`:** User MCP servers của Claude nằm ở `~/.claude.json` (`mcpServers`), nhưng `seed_account` và `copy_config_from` (`app/src-tauri/src/accounts.rs:96-108, 439-454`) chỉ chép `settings.json` + `CLAUDE.md` (Claude) và `config.toml` (Codex); bỏ sót hoàn toàn `.claude.json[mcpServers]`, `skills/`, `commands/`, `agents/`, `plugins/`, và `~/.codex/AGENTS.md`, `memories/`, `rules/`. | Kiểm tra đối chiếu trực tiếp với `app/src-tauri/src/agent_config.rs:79,108,232` và `guides.rs:66`. |
| **F-04** | **Đếm gấp đôi / gấp ba chi phí & token (Double-Counting) làm khóa nhầm Project Budget:** `transcript_move` (`accounts.rs:593-600`) chép `.jsonl` sang Account B nhưng giữ nguyên bản gốc ở Account A. Cả `UsageLedger` (`crates/kelpied/src/usage_ledger.rs:231`) lẫn `CostPage` (`app/src-tauri/src/usage_report.rs:59`) đều định danh theo `PathBuf` vật lý nên cộng dồn toàn bộ lịch sử cũ một lần nữa sau mỗi lần switch, kích hoạt nhầm `budget_hold` / `budget_refusal` và nhân bản dòng trong History Panel. | Xác minh trực tiếp trên cấu trúc `State.files` của `usage_ledger.rs` và `transcript_files(homes)` của `agent_history.rs:307-334`. |
| **F-05** | **Chiếm dụng OS Keyring toàn máy tới 30 giây & ghi đè xóa vĩnh viễn token trong `with_borrowed_live`:** Khi access token 1h của slot `agy` phụ (Account B) hết hạn, `usage/agy.rs:122` gọi `with_borrowed_live` (`account_swap.rs:585-654`) tráo token B vào OS Keyring thật của máy để chạy `agy usage --json` (timeout 30s). Nếu `agy.exe` hoặc Antigravity IDE đang chạy của Account A tự refresh và ghi `A_v2` vào keyring trong lúc đó, dòng `642-648` không kiểm tra email mà ghi thẳng `A_v2` đè lên slot B (xóa vĩnh viễn B), rồi `RestoreGuard` ghi đè `A_v1` cũ lên `A_v2`! | Xác minh luồng tương tranh liên tiến trình trên `account_swap.rs:585-654` (`lock_for("agy")` chỉ là mutex nội bộ trong Tauri). |
| **F-06** | **100% Sub-sessions (`sub.spawn`, `run.create` từ session) bị rơi về Default Account:** `child_params` (`crates/kelpied/src/daemon/sub_rpc.rs:146-158`) và `prepare_session_run` (`sub_rpc.rs:1246`) không truyền trường `"env"` từ session cha cũng như không tra cứu active account catalogue. Đồng thời `session.create` từ trong session cấm truyền `env` (`sub_rpc.rs:475`). | **Đã tái hiện trực tiếp (Kịch bản 3A, 3B, 3C, 4B):** Cha chạy trên `acc2` gọi `sub.spawn` tạo con Claude `#11` và con Codex `#12` → cả hai nhận `spec.env = {}`, rơi về `~/.claude` / `~/.codex`! Hệ quả dây chuyền (Kịch bản 4B): `10,000 tokens` của sub-session `#11` bị `usage.get` tính là **`0 tokens`** vì `agent_home` tìm nhầm ở `~/.claude`! |
| **F-07** | **`AgentLimits` khóa toàn cục theo tên `agent` thay vì `(agent, account)`:** `crates/kelpied/src/agent_limits.rs:14-31` chỉ lưu `BTreeMap<String, u64>` theo `kind` (`"claude"`). Khi Account A chạm limit, Roster và Task Board (`sub_rpc.rs:301`, `board_rpc.rs:433`) loại bỏ hoàn toàn Claude Code dù Account B và C còn 100% quota. | Xác minh trực tiếp trên `agent_limits.rs:14-31` và `session_rpc.rs:64,556`. |

### 6.2. Các Điểm Nghẽn HIGH & MEDIUM Khác Đã Xác Minh Thực Nghiệm

- **Desync hoàn toàn trên Shell Pane & Floating Terminal (F-09 / Kịch bản 1B):** Mở Shell pane (`PowerShell` PID `25968`) trong cùng project nhận `CLAUDE_CONFIG_DIR=null, CODEX_HOME=null, OMP_PROFILE=null`. Người dùng gõ `claude` hoặc `codex` trong Shell pane bị rơi ngầm về tài khoản Default. Trang **Agent Setup** (`agent_config.rs:88,129`) cũng chỉ đọc/ghi Default Account.
- **Độ lệch số liệu giữa `usage_ledger.rs` (Daemon) và `usage_report.rs` (Cost Page) + gộp chung tài khoản (F-10, F-11 / Kịch bản 4A, 4B):**
  - Thực nghiệm Kịch bản 4A chứng minh `UsageLedger` không quét thư mục trên đĩa (`usage.get` trả `0 tokens` cho các transcript sẵn có trên `acc2`), bỏ sót 100% OMP (`usage_ledger.rs:50-56`), bỏ sót Chat chạy khi đóng cửa sổ chưa sync `agent_session_id`, và gộp chung chi tiêu của mọi tài khoản vào một khóa `agents.claude` duy nhất. Ngược lại `CostPage` (`usage_report.rs`) bỏ sót 100% `agy`, còn `session_usage.rs:420` hardcode thư mục Default làm mất Context Ring của mọi profile phụ OMP.
- **Single-Use Refresh Token Race & Kẹt cứng macOS Keychain (F-13, F-14):** `refresh_claude_token` (`usage/claude.rs:331`) và `refresh_codex_token` (`usage.rs:246`) không giữ khóa file liên tiến trình (`proper-lockfile`) và vứt bỏ refresh token mới trong RAM nếu `read_to_string != raw`; trên macOS (`file_backed == false`), Kelpie không ghi ngược token mới vào Keychain nên các tài khoản phụ kẹt ở `"sign-in expired"`.
- **Phớt lờ `autoPickAccount` trên diện rộng & Rò rỉ ngược `side_question_env` (F-08, F-15, F-18 / Kịch bản 3E):** `newChat`, Task Board (`buildLaunchCatalogue`), Mobile, Runs, AI Git actions và Automations đều không gọi `resolveAccountForLaunch`. Thực nghiệm Kịch bản 3E chứng minh khi session cha ở Default (`env = {}`) còn UI đã chuyển sang `acc2`, `session.side_question` bị rò rỉ nhầm sang `acc2`!
- **Background Poll 5 phút bỏ rơi tài khoản phụ & Không xóa cache lỗi (F-16, F-19):** `UsageMeters` chỉ poll 1 active account; tài khoản phụ chưa có cache bị xếp sau tài khoản chỉ còn `1%`, hoặc giữ cache cũ 12h ngay cả khi đã `"sign-in expired"`, làm `Auto-pick best` chọn nhầm tài khoản hỏng.
- **Lỗ hổng bao phủ của 125 Unit Tests hiện tại (Kịch bản 5):** Toàn bộ **36/36 Vitest** và **89/89 Cargo tests** hiện đều PASS vì mock đứt đoạn tại ranh giới IPC (`accounts.test.ts` chỉ test `switchRefusal` với mock `daemon`, `daemon/tests.rs` chỉ test `set_env_restart` cho `"claude"` và `"shell"`, `subs/tests.rs` chưa có test nào cho non-default account).

---

## Mục 7: Thiết kế Kiến trúc & UX Toàn diện ("Zero-Proxy, Full-Sync Account Cockpit")

Tổng hợp toàn bộ bài học từ mã nguồn `pitboard`, `cc-switch`, `CodexBar`, cơ chế gốc của `claude 2.1.353` / `codex 0.179.0` / `agy 1.6.1`, cùng 19 lỗi nghẽn vừa kiểm chứng thực nghiệm, kiến trúc chuẩn cho Kelpie gồm **5 trụ cột thiết kế**:

### 7.1. Trụ cột 1 — "Shared-State Profile Vault" + Đồng bộ Hai chiều với CLI Gốc (Trong & Ngoài Kelpie)

Mục tiêu: **Vừa chạy được nhiều phiên khác tài khoản song song bên trong Kelpie, vừa đồng bộ 100% skills/MCP/plugins/lịch sử và tài khoản mặc định với terminal/IDE bên ngoài Kelpie.**

1. **Chia sẻ 100% Cấu hình & Lịch sử qua NTFS Directory Junctions (Windows, không cần quyền Admin) / Symlinks (macOS/Linux):**
   - **Claude Code (`<data>/accounts/claude/<id>/`):**
     - Junction / Symlink trực tiếp: `projects`, `skills`, `rules`, `agents`, `commands`, `plugins` → trỏ về `~/.claude/<folder>`.
     - Liên kết / đồng bộ `settings.json`, `CLAUDE.md`, `keybindings.json` với `~/.claude/`.
     - Merge có chọn lọc `<account_dir>/.claude.json`: đồng bộ tự động `mcpServers`, `projects[*].mcpServers`, `hasCompletedOnboarding: true` từ `~/.claude.json`, giữ độc lập duy nhất `oauthAccount` & `userID`.
     - **Lợi ích kép:** Xóa sổ hoàn toàn hàm `transcript_move` (không cần copy `.jsonl`), **triệt tiêu tận gốc lỗi F-03 (mất MCP/skills) và F-04 (đếm gấp đôi chi phí/lịch sử)** vì mọi tài khoản cùng đọc/ghi trên đúng một file `<uuid>.jsonl` duy nhất trong `~/.claude/projects/`!
   - **Codex CLI (`<data>/accounts/codex/<id>/`):**
     - Junction / Symlink trực tiếp: `sessions`, `sqlite`, `skills`, `memories`, `rules`, `prompts` → trỏ về `~/.codex/<folder>`, kèm đồng bộ chỉ mục `state_5.sqlite`, `AGENTS.md`, `hooks.json` và `config.toml` (luôn ép `cli_auth_credentials_store = "file"`).
     - Giữ `<account_dir>/auth.json` là **tệp vật lý độc lập (`nNumberOfLinks == 1`)** (tuân thủ `storage_file_windows.rs:53-58`) và cô lập `<account_dir>/app-server-daemon/` để hai phiên song song không chạm chung daemon nội bộ của Codex.
   - **Antigravity (`agy 1.6.1`):**
     - Nâng cấp `AgyLiveStore` xử lý trọn vẹn cả 3 bề mặt lưu trữ: Keyring `gemini:antigravity-unified` (+ `go-keyring-base64:` trên macOS), `~/.gemini/antigravity-cli/antigravity-oauth-token`, và mảnh ghép **`~/.gemini/jetski-standalone-oauth-token`**.
     - Khi đổi tài khoản global cho `agy`, chạy `agy server restart` để làm mới daemon `agy server` ngầm; đồng thời với các phiên `agy acp` (Chat View) hoặc phiên TUI cần chạy song song nhiều tài khoản trong Kelpie, hỗ trợ chế độ cô lập `--process-per-session --gemini-dir=<account_gemini_dir>` (hoặc `--no-server`) kết hợp `AGY_CLI_FORCE_FILE_TOKEN_STORAGE=true` và junction thư mục `config/` về `~/.gemini/antigravity-cli/config`.

2. **Đồng bộ Shell Panes & Tùy chọn "Sync Active Account to System Default" (Chống Split-Brain Refresh Token):**
   - **Bên trong Kelpie:** Tiêm mặc định `CLAUDE_CONFIG_DIR`, `CODEX_HOME`, `OMP_PROFILE` của tài khoản active vào mọi **Shell Pane** và **Floating Terminal** mới (có toggle bật/tắt trong Settings) để gõ `claude` / `codex` trong terminal của Kelpie luôn khớp 100% với tài khoản trên thanh trạng thái (xử lý dứt điểm **F-09 / Kịch bản 1B**).
   - **Bên ngoài Kelpie (Windows Terminal / VS Code / Cursor):** Cung cấp chế độ **"Sync with System CLI (`~/.claude` / `~/.codex`)"**:
     - Áp dụng quy tắc **Single-Owner Refresh Token (Park / Unpark Invariant)** của Pitboard: một tài khoản tại một thời điểm chỉ có **1 bản `refresh_token` sống duy nhất**. Khi Tài khoản B được đặt làm System Default, các phiên của B chạy thẳng trên `~/.claude` / `~/.codex`; trước khi chuyển System Default từ B sang C, Kelpie chiếm khóa `.oauth_refresh.lock` + `.storage-write.lock` (`proper-lockfile`), thu hoạch token mới nhất từ `~/.claude` cất về vault của B rồi mới splice 7 khóa OAuth của C vào `~/.claude`. Nhờ đó terminal ngoài Kelpie luôn đồng bộ mà không bao giờ bị lỗi `invalid_grant` do hai nơi cùng giữ một single-use refresh token.

### 7.2. Trụ cột 2 — Enroll Cô lập 1-Click & Tự động Nhận diện Login Ngoài luồng

- **Enroll trong Temp Home cô lập (`<data>/tmp/enroll-<uid>`):** Khi bấm `+ Add Account`, chạy `claude auth login` (`CLAUDE_CONFIG_DIR=<tmp>`), `codex -c cli_auth_credentials_store="file" login` (`CODEX_HOME=<tmp>`), hoặc `agy login` (`HOME=<tmp>`, `AGY_CLI_FORCE_FILE_TOKEN_STORAGE=true`) trong thư mục tạm hoàn toàn tách rời, sau đó thu hoạch credential vào slot tài khoản mới. Cách này **không bao giờ kích hoạt `POST /oauth/revoke` của Codex làm hủy mất tài khoản cũ**, và với `agy` **không bao giờ phải xóa trắng OS Keyring đang sống trong lúc chờ người dùng đăng nhập trình duyệt** (nếu người dùng đóng tab giữa chừng, phiên hiện tại không hề bị chạm tới).
- **Out-of-band Login Detection cho toàn bộ 5 Agents (Vá F-17):** Lưu `last_known_email` + `token_fingerprint` cho cả `claude`, `codex`, `agy`, `devin`. Nếu người dùng gõ `/login` bên trong một terminal làm đổi email, Kelpie tự động invalidate cache quota cũ và hiện gợi ý 1-click cập nhật nhãn hoặc tách thành slot tài khoản mới.

### 7.3. Trụ cột 3 — Zero-Touch Multi-Account Telemetry Engine (An toàn Refresh Token & Chống `429`)

1. **Loại bỏ vĩnh viễn `with_borrowed_live` (Vá F-05):**
   - Tier 1 của `agy` giữ nguyên gọi trực tiếp Cloud Code Assist HTTP API (`loadCodeAssist` + `retrieveUserQuotaSummary` / `fetchAvailableModels`).
   - Khi token hết hạn cần xuống Tier 2 (`agy usage --json`), chạy `agy --no-server usage --json` trong thư mục tạm `<data>/tmp/agy-probe-<id>` với `AGY_CLI_FORCE_FILE_TOKEN_STORAGE=true` (nếu là tài khoản đang live trên máy thì chỉ ghi bản `AccessOnly` đã cắt `refresh_token`; nếu là tài khoản parked thì ghi bản đầy đủ và thu hồi token mới sau khi refresh) — **0% tương tác với OS Keyring thật**.
2. **Parked-Only Token Renewal + `proper-lockfile` + macOS Keychain Write-Back (Vá F-13, F-14):**
   - Không bao giờ chủ động gọi `/oauth/token` xoay `refresh_token` cho một tài khoản đang có tiến trình `claude` / `codex` sống trong `kelpied` (ưu tiên đọc từ `claude-status` hook hoặc đợi chính CLI tự refresh).
   - Khi refresh cho tài khoản *parked* (không có tiến trình sống), sử dụng khóa tệp tương thích `proper-lockfile` (`.oauth_refresh.lock` + `.storage-write.lock`), merge JSON nguyên tử cập nhật `accessToken` + `refreshToken` (không vứt bỏ `R2` vì so sánh chuỗi thô), và trên macOS ghi ngược vào Keychain qua `security add-generic-password -U` với đường dẫn đã `canonicalize`.
3. **Ngân sách Poll Song song Thích ứng & Xóa Cache Lỗi Tức thì (Vá F-16, F-19):**
   - Gom lệnh poll đa tài khoản xuống một command Rust chạy song song (`std::thread::scope`) với ngân sách thích ứng `floor = shortest_window_seconds / 100` (3 phút cho tài khoản active / đang gần cạn; 15–30 phút cho tài khoản parked nhàn rỗi) và khóa cứng theo `429 Retry-After`.
   - Khi một tài khoản trả về `401` / `"not signed in"` / `"sign-in expired"`, đánh dấu trạng thái `expired: true` ngay trong `quota-cache.ts` để `Auto-pick best` và `LimitBanner` loại nó ra khỏi danh sách đề xuất và hiện nút *"Re-authenticate"*.

### 7.4. Trụ cột 4 — Chuyển Tài khoản 1-Click Mượt mà trên Cả Terminal, Chat View & Toàn bộ Hệ sinh thái Daemon

1. **Hợp đồng thống nhất cho Terminal & Chat View (Vá F-01, F-02, F-08, F-12):**
   - Ghi nhận tường minh định danh tài khoản trên `SessionSpec.env` (`KELPIE_ACCOUNT = "<id>|default"`) cho mọi phiên ngay từ lúc khởi tạo để phiên Default không bao giờ bị `ownEnv(s)` hiểu nhầm là `undefined` khi chuyển Chat ↔ Terminal hoặc reload (**vá F-02**).
   - Mở rộng `Daemon::set_env_restart` (`session_rpc.rs`) hỗ trợ đầy đủ `claude`, `codex`, `omp` (`OMP_PROFILE`), `agy` và `devin` (`KELPIE_ACCOUNT`), dừng tiến trình lịch sự (`Ctrl+C` flush JSONL trước khi kill, chỉ tốn ~200ms trên ConPTY), và luôn tự khôi phục phiên nếu có bất kỳ lỗi nào (**vá F-01, F-12**).
   - Mở khóa hoàn toàn **Switch Account ngay trong Chat View**: gọi `reloadChatSession` / `replaceChat` với `targetEnv` mới + cờ chính thức **`--allow-account-switch`** trong `claudeArgs` (`claude-adapter.ts`). Khi phiên đang `idle` hoặc đang dừng ở `LimitBanner`, bấm **1 click chuyển thẳng ngay lập tức (< 1s) không bật hộp thoại `confirmDialog`** (chỉ hỏi confirm nếu agent đang `working`).
   - Với Claude Code ở chế độ Terminal khi dùng chế độ Global/Spliced Credentials: tận dụng khả năng **Hot-Adoption** tự đọc lại `.credentials.json` theo `mtime` để đổi tài khoản **0ms downtime mà không cần kill tiến trình**!
2. **Nối liền Sub-sessions, Roster, Task Board, Runs, Side Questions & Usage Ledger (Vá F-06, F-07, F-10, F-11, F-15, F-18):**
   - `sub.spawn` & `prepare_session_run` (`sub_rpc.rs`): tự động kế thừa account env của cha khi cùng `kind`, và lấy tài khoản tốt nhất từ `LaunchCatalogue` đã đồng bộ từ app xuống daemon khi khác `kind` (**vá F-06**).
   - `side_question_env` (`daemon.rs`): khi cùng `kind` với cha Default, xóa sạch `CLAUDE_CONFIG_DIR`/`CODEX_HOME` từ `params.env` (**vá F-18**).
   - `AgentLimits` (`agent_limits.rs`): đổi khóa từ `agent` sang `(agent, account_id)` để Account A chạm limit không khóa Roster/Task Board chuyển việc sang Account B (**vá F-07**).
   - Nối `resolveAccountForLaunch` (`autoPickAccount`) vào tất cả các cửa ngõ khởi chạy (`newChat`, `buildLaunchCatalogue`, `runs.ts`, `runs-page.tsx`, `git-panel.tsx`) (**vá F-15**).
   - Bổ sung chiều `account_id` vào `UsageLedger` (`Tracked`), bật parser `UsageAgent::Omp`, truyền đúng `home` của profile OMP trong `session_usage.rs:420`, tự ghi `spec.agent_session_id` từ `chat/turns.rs`, và quét transcript `agy` trong `usage_report.rs` (**vá F-10, F-11**).

### 7.5. Trụ cột 5 — Thiết kế Trải nghiệm Người dùng (UX) Thuận tiện Nhất

1. **Account Pill trực tiếp trên Thanh Header của Pane / Chat Composer:**
   - Ngay góc phải của mỗi pane (Terminal và Chat View) hiển thị pill nhỏ gọn: `[● Work · 5h 78%]`.
   - Click vào pill mở menu thả xuống xếp hạng sẵn tất cả tài khoản của agent đó theo `% quota còn lại` kèm vạch tốc độ tiêu thụ (*pace*) và đồng hồ đếm ngược giờ reset (`resets in 1h40m`). Click chọn 1 tài khoản → chuyển ngay tại chỗ trong 1 click.
2. **Bảng Điều khiển Đa Tài khoản Hợp nhất trên Status Bar (Pitboard-style Multi-Account Popover):**
   - Chip trên Status Bar hiển thị hạn mức của tài khoản đang active kèm huy hiệu tổng sức chứa của nhóm tài khoản (ví dụ `Claude [5h 82% | W 45%] · +2`).
   - Hover/Click mở thẻ tổng quan hiển thị **song song tất cả tài khoản đã đăng nhập** của agent đó trên cùng một mặt phẳng (mỗi dòng có thanh `5h` + thanh `Week` + vạch `Even Pace` + nút radio 1-click đổi active + nút ghim `System Default`), không còn ẩn hạn mức chi tiết của tài khoản phụ sau một con số rút gọn.
3. **Chế độ Tự động Luân chuyển Thông minh (Opt-in Smart Rotation):**
   - **Cho phiên mới (`Auto-pick best quota`):** Luôn chọn tài khoản có `effective_remaining` cao nhất (kết hợp ưu tiên xả tài khoản nào có cửa sổ `5h` hoặc `Week` **sắp tới giờ reset trước** để tận dụng tối đa quota trước khi reset về 0!).
   - **Cho phiên đang chạy (`Auto-switch on rate limit` — Opt-in):** Khi một phiên đang chạy bị dừng do chạm 100% usage limit (hoặc chạm ngưỡng 95% giữa hai turn khi đang `idle`), thay vì chỉ đứng chờ hoặc hiện `LimitBanner` đợi người dùng tự bấm, Kelpie có thể tự động chuyển phiên sang tài khoản kế tiếp còn hạn mức (kèm cooldown 5 phút chống lặp và thông báo toast có nút `Undo`).
