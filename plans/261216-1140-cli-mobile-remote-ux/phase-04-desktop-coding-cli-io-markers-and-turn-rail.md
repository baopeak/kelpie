# Phase 4: Desktop Coding CLI — Phân tách Input/Output, Pinned Prompt & Docked Composer

**Ưu tiên:** P1 (tối ưu trực tiếp giao diện Coding CLI trên máy tính trong Ảnh 3 — Devin Desktop và Ảnh 4 — Claude Code Desktop).
**Tầng ảnh hưởng:** Desktop UI (`app/src/components/`, `app/src/lib/`, `app/src/styles.css`, `app/src/locales/vi/`) và bổ sung sự kiện nhẹ (additive) ở daemon `crates/kelpied/src/` để đồng bộ mốc câu lệnh gửi từ mọi nguồn (Desktop + Mobile).
**Phụ thuộc:** Độc lập (có thể triển khai song song với Phase 1–3).
**Ước lượng:** 2.5 ngày.

---

## 1. Các vấn đề thực tế từ Ảnh 3 (Devin Desktop) & Ảnh 4 (Claude Code Desktop)

1. **Input của người dùng chìm nghỉm giữa biển chữ Output**:
   - Ảnh 3 (Devin): câu lệnh `Tiếp tục công việc còn đang dở trong ph…` bị đẩy vào góc phải dưới với nền xám đậm gần như đồng màu `#141823`.
   - Ảnh 4 (Claude Code): câu lệnh `› Lên mạng nghiên cứu kĩ... [Image #8..10]` dùng chung cỡ chữ, màu chữ và màu nền với 45 dòng kết quả bên trên.
2. **Không nhảy được giữa các lượt hỏi trên TUI hiện đại**:
   - `app/src/lib/terminal-host.ts:219-228` (`markPrompt`) bỏ qua toàn bộ `alt-screen` (`buffer.active.type !== "normal"`), bỏ qua câu lệnh gửi từ Mobile (`Verb::Input`), bỏ qua câu lệnh gửi trước khi re-attach, và không vẽ bất kỳ vạch trực quan nào trên thanh cuộn hay đầu pane.
3. **2 thanh trạng thái xếp chồng ở đáy Ảnh 4**:
   - Statusline của Claude Code (`5h 2% ↻ 4h40m | 7d 19% ↻ 6d6h | ctx 32%`) nằm sát trên thanh `status-bar.tsx` của Kelpie (vốn cũng in lặp lại `2% 4h27 | 5h ... | 22% ...`), tạo 5 dòng thông số chật chội ngay dưới vùng mắt đọc/gõ.
4. **Thiếu cầu nối dễ thấy sang Chat View & Khung nhập tách biệt (Docked Composer)**:
   - Ở pane đơn (`!hasHeader()` tại `pane-view.tsx:103`), các nút `Chat View` và `Compose` bị ẩn trong cụm icon nhỏ chỉ hiện khi di chuột vào góc trên-phải.

---

## 2. Thiết kế trực quan Desktop Coding CLI

```text
┌──────────────────────────────────────────────────────────────────────────────┐
│ ● ✻ Claude · Kiếm tiền video dài và Shorts   [💬 Chat] [✎ Khung nhập] [?] [+] │
├──────────────────────────────────────────────────────────────────────────────┤
│ ┃ › Lên mạng nghiên cứu kĩ xem các video trong dự án... (+3 ảnh) · Rảnh 19:47│ ← Pinned Prompt Strip (28px)
│                                                               [↑] [↓] [Lịch sử]│   Tách rõ Input đang làm!
├────────────────────────────────────────────────────────────────────────────┬─┤
│ ⎿ Wrote 33 lines to status.md                                              │ │
│   1 # Pilot castle-warm: status 2026-12-14                                 │▓│ ← Prompt Gutter Rail (6px)
│ ...                                                                        │ │   Vạch màu Kelpie Rust (#E8743B)
│ ● Đã dựng xong hai khung hình thử cho phim lâu đài Hedingham...            │ │   tại từng lượt Input; hover hiện
│ ┌───────────┬─────────────────────┬────────┬────────┬────────────┐         │ │   preview câu lệnh, click nhảy tới!
│ │ Model     │ Bản                 │ Điểm A │ Điểm B │ Kết quả    │         │▓│
│ └───────────┴─────────────────────┴────────┴────────┴────────────┘         │ │
│ * Brewed for 46m 1s · done 19:47                                           │ │
├────────────────────────────────────────────────────────────────────────────┴─┤
│ (Tùy chọn bật 1 click — Docked Composer: vùng Input tách hẳn khỏi Output!)   │
│ ┃ [ @file  @diff  @selection  📎 Ảnh  🎤 ]                                    │
│ ┃ Nhập lệnh cho Claude... (Enter gửi · Shift+Enter xuống dòng · ↑ lịch sử) [➤]│
├──────────────────────────────────────────────────────────────────────────────┤
│ ● Quota 2% · 19% ▾ │ ▲ Cost │ RAM 2.4 GB │ 16.0 GB free │ 4 sessions         │ ← Status bar gọn, khử lặp quota
└──────────────────────────────────────────────────────────────────────────────┘
```

---

## 3. Thay đổi chi tiết theo tầng

### 3.1. Theo dõi mốc câu lệnh thống nhất (Unified Prompt Log — Desktop + Mobile)
- **Tầng Daemon (`crates/kelpied/src/session.rs`):**
  - Thêm vòng đệm nhẹ `recent_prompts: VecDeque<PromptRecord>` (tối đa 50 mục/phiên, mỗi mục gồm `{ ts_ms, text_preview (<= 160 chars), source: "desktop" | "phone" | "composer" }`) ghi nhận mỗi khi có `Verb::Input` từ điện thoại hoặc lệnh gửi có cờ `is_prompt` từ `Composer`.
  - Trả kèm `last_prompt` trong `SessionInfo` (`session.list` / sự kiện `session.changed` — trường `Option<PromptPreview>` có `#[serde(default, skip_serializing_if = "Option::is_none")]`, 100% tương thích ngược với client cũ).
- **Tầng Desktop (`app/src/lib/terminal-host.ts`):**
  - Mở rộng `marks` trong `TermView` thành `PromptMark { marker: IMarker | null; lineHint: number | null; text: string; ts: number; source: "kbd" | "composer" | "phone" }`:
    - Khi gõ trực tiếp trong `xterm` và nhấn `\r`: đọc nội dung dòng hiện tại tại con trỏ (bỏ tiền tố `›`/`❯`/`PS ...>`) để lưu preview thay vì chỉ lưu số dòng trống!
    - Khi gửi qua `Composer` hoặc nhận thông báo `last_prompt` mới từ điện thoại: tự động gắn thêm `PromptMark` tại dòng hiện tại của buffer (nếu `buffer.active.type === "normal"` thì đăng ký `IMarker`; nếu `alt-screen` vẫn lưu vào danh sách lịch sử câu lệnh để hiện trên **Pinned Prompt Strip** và menu nhảy lịch sử!).
  - **Không tác động tới đường dữ liệu PTY nhị phân**: không parse hay chỉnh sửa byte luồng terminal đi vào `xterm.write()`, giữ nguyên 0% overhead WebGL rendering.

### 3.2. Thanh ghim câu lệnh gần nhất & Vạch đánh dấu thanh cuộn (`app/src/components/terminal-pane.tsx`, `styles.css`)
- **Pinned Prompt Strip (`.term-pinned-prompt`, 28px, chỉ hiện cho `isAgentKind(s.kind)` khi đã có ít nhất 1 prompt — có công tắc tắt trong Settings → Appearance)**:
  - Trái: vạch dọc 3px màu Kelpie Rust (`var(--accent)`), biểu tượng `›`, câu lệnh gần nhất cắt gọn 1 dòng (click vào bung popover đọc trọn câu lệnh + danh sách 10 lượt hỏi gần nhất trong phiên để nhảy tới hoặc copy lại!).
  - Phải: nhãn trạng thái + thời lượng lượt hiện tại (nếu đang chạy), nút nhảy **`↑`** / **`↓`** (gọi `view.jumpPrompt(-1 | 1)` ngay cả khi đang ở cuối trang — không còn bị giấu trong `scroll-pill` chỉ hiện khi đã cuộn lên!).
  - Phản ánh nguồn gửi: nếu câu lệnh gần nhất gửi từ điện thoại, gắn huy hiệu nhỏ `📱` để người dùng ngồi lại bàn máy tính biết ngay điện thoại vừa ra lệnh gì.
- **Prompt Gutter Rail (`.term-prompt-rail`, 6px sát mép phải của `TerminalPane`, chỉ hiện khi có ≥ 1 marker trên normal buffer)**:
  - Tính tỷ lệ vị trí `y = mark.marker.line / totalLines` bằng `ResizeObserver` + `onScroll` (không loop, không timer).
  - Vẽ các vạch ngang nhỏ `6×3px` màu `var(--accent)`. Di chuột hiện tooltip preview câu lệnh + giờ gửi; bấm vào gọi `term.scrollToLine(Math.max(0, y - 1))` và nháy sáng dịu 1 lần vùng dòng đó (tuân thủ `prefers-reduced-motion`).

### 3.3. Chế độ Khung nhập cố định tách biệt (Docked Composer — `app/src/components/composer.tsx`, `pane-view.tsx`, `styles.css`)
- Bổ sung chế độ `composerMode: "float" | "docked"` (lưu per-pane hoặc theo cài đặt chung, chuyển bằng 1 nút ghim ngay trên `Composer` hoặc nút `✎` trên thanh công cụ pane).
- Khi ở chế độ **Docked**:
  - `Composer` gắn cố định ở đáy `.pane-body` bên dưới `TerminalPane` (dùng flex column, `TerminalPane` co lại mượt qua `ResizeObserver` → `fitNow()`).
  - Bề mặt riêng (`var(--bg-elev-1)`, đường viền trên 1px rõ, vạch trái `2px solid var(--accent)` khi focus), phân tách hoàn toàn **Vùng gõ Input của người dùng** với **Vùng đọc Output của agent** ở trên!
  - Gửi xong không tự đóng khung như chế độ `float` — cho phép người dùng làm việc hoàn toàn giống giao diện chat hiện đại ngay cả với Devin, Gemini CLI, Aider, OpenCode, Codex hay Claude TUI.
  - **Nút chuyển nhanh `Terminal ↔ Chat`** dễ thấy hơn: trên pane đơn của `claude` / `codex`, luôn giữ pill nhỏ gọn mờ dịu (`Chat` / `Khung nhập`) ở góc phải trên cùng thay vì giấu hoàn toàn cho đến khi hover mù.

### 3.4. Khử trùng lặp Thanh trạng thái đáy (`app/src/components/status-bar.tsx`, `interface-settings.tsx`)
- Thêm tùy chọn **Settings → Interface → Status bar: `Gọn khi đang mở CLI có statusline` (mặc định: bật)**:
  - Khi pane đang focus là một `TerminalPane` của agent đã tích hợp `claude_status` (có `statusLine` tùy chỉnh đang chạy, như Ảnh 4), tự động gộp nhóm các thanh tiến độ quota dài (`5h ───`, `7d ───`, `W ───`) trên `status-bar.tsx` thành 1 nút pill tổng gọn (ví dụ `Quota 2% · 19%`), bấm vào vẫn mở đầy đủ bảng chi tiết như cũ.
  - Giảm ~60% nhiễu thị giác ở mép dưới màn hình mà không làm mất thông tin.

---

## 4. Kiểm thử & Nghiệm thu Phase 4

- **Unit & Rust tests:**
  - `cargo test -p kelpied`: kiểm tra vòng đệm `recent_prompts` giới hạn 50 mục, cắt preview đúng biên UTF-8 với tiếng Việt, tương thích ngược khi deserialize state cũ thiếu trường.
  - Vitest (`app/src/lib/terminal-host.test.ts` mở rộng): kiểm tra ghi nhận `PromptMark` từ 3 nguồn (gõ `\r`, `Composer`, `last_prompt` từ daemon/phone), tính tỷ lệ rail marker an toàn khi `totalLines === 0` hoặc marker bị dispose khi tràn scrollback.
- **Real-app verification (isolated daemon, Windows):**
  - Mở phiên shell + mock agent TUI in 120 dòng chữ và bảng:
    1. Gửi 3 lệnh (2 từ desktop, 1 từ phone/CLI call) → `Pinned Prompt Strip` cập nhật đúng câu lệnh mới nhất, `Prompt Gutter Rail` hiển thị đủ 3 vạch cam, click vạch 1 cuộn đúng tới dòng lệnh 1.
    2. Bật `Docked Composer` → `xterm.js` tự `fitNow()` chuẩn xác không bị che dòng cuối, gõ tiếng Việt + gửi lệnh mượt mà.
    3. Chạy `python scripts/perf/perf_gate.py` so với `scripts/perf/baseline.json` để đảm bảo 0% hồi quy hiệu năng terminal và 0% CPU idle tăng thêm.
