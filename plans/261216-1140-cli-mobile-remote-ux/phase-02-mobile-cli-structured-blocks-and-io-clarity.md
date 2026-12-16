# Phase 2: Phân tách Input/Output & Chế độ đọc cho Mobile CLI

**Ưu tiên:** P0 (giải quyết trực diện yêu cầu *"phân tích các ảnh chụp... Giúp người dùng phân biệt input output,..."* cho giao diện Mobile Terminal trong Ảnh 1 & Ảnh 2).
**Tầng ảnh hưởng:** Phone client (`app/phone/src/`). Không thay đổi định dạng dây (wire format) của `ScreenSync`.
**Phụ thuộc:** Phase 1.
**Ước lượng:** 3 ngày.

---

## 1. Các vấn đề thực tế từ Ảnh 1 (Devin Mobile) & Ảnh 2 (Claude Code Mobile)

1. **Input và Output hòa làm một khối đen đơn sắc**: Câu lệnh người dùng (`› Lên mạng nghiên cứu kĩ...` ở Ảnh 2; `Tiếp tục công việc còn đang dở trong ph...` ở Ảnh 1) không có viền, không có nền phân tách, không có nhãn `Bạn`.
2. **Câu lệnh căn phải của Devin bị vỡ dòng sai lề trên Mobile**: ~75 khoảng trắng đầu dòng của terminal 115 cột bị kéo sang điện thoại 45 cột khiến chữ `Tiếp tục` nằm lẻ ở mép phải và phần sau rơi xuống dòng 2.
3. **Bản nháp trên TUI máy tính bị lẫn vào màn hình, dễ bị gửi đè**: Ảnh 2 có sẵn `› Lên mạng nghiên cứu kĩ... không[Image #8] [Image #9] [Image #10]` trong ô nhập của Claude Code. Điện thoại không nhận diện và không cảnh báo trước khi người dùng gõ thêm câu khác.
4. **Chân trang TUI chiếm 35% khung terminal**: Thanh trạng thái `Opus 5.5 / D:\Works\... / ctx 32% / 5h 2% / 7d 19% / +2710 -159 / bypass permissions on` gói thành 7 dòng màu chói ở đáy Ảnh 2; trên Ảnh 1 là 4 dòng placeholder + statusbar Devin.
5. **Vỡ dòng kép ("cầu thang chữ mồ côi") & bảng vỡ nát**: Văn bản tiếng Việt ngắt cứng ở cột ~108 của desktop bị wrap lần hai ở cột ~48 trên iPhone; danh sách `✓ 1..5` không có thụt lề treo; bảng ASCII (`┌─┬─┐`) bị bẻ gãy khi màn hình hẹp.

---

## 2. Thiết kế giao diện mới (Wireframe Mobile CLI — Chế độ đọc thông minh)

```text
┌─────────────────────────────────────────┐
│ <  Kiếm tiền video dài...  [🖥] [⚡] [●] │  ← Header gọn (nút Màn hình ở đây, Phase 3)
│    Rảnh · claude · ai-affiliate     ▾   │
├─────────────────────────────────────────┤
│ [Chế độ đọc | Raw]   • 2 lượt gần đây   │  ← Dải nhỏ 28px (chỉ hiện với agent)
├─────────────────────────────────────────┤
│ ┌─────────────────────────────────────┐ │
│ │ ▸ Công cụ · Wrote 33 lines status.md│ │  ← Khối Tool gọn, màu dịu (mở/thu)
│ └─────────────────────────────────────┘ │
│                                         │
│ Đã dựng xong hai khung hình thử cho     │  ← Agent Output: reflow tự nhiên,
│ phim lâu đài Hedingham. Cả hai lượt     │    không còn dòng mồ côi 2 từ!
│ chấm mù đều qua quy tắc dừng...         │
│ ┌─ Bảng (cuộn ngang nguyên vẹn) ──────┐ │
│ │ Model      │ Bản │ Điểm A │ Điểm B  │ │  ← Bảng ASCII giữ white-space: pre
│ │ gpt-6.2    │ v4  │   6    │   7     │ │    cuộn ngang độc lập, không gãy cột
│ └─────────────────────────────────────┘ │
│ ⏱ Xong 19:47 (46m 1s)                   │  ← Huy hiệu kết thúc lượt gọn
│                                         │
│ ┃ BẠN · Nháp đang nằm trên máy tính     │  ← Thẻ Draft TUI (viền cam/hổ phách)
│ ┃ Lên mạng nghiên cứu kĩ xem các video  │    Cảnh báo rõ trước khi gửi đè!
│ ┃ trong dự án... [Image #8][#9][#10]    │
│ ┃ [Gửi nháp này (⏎)]  [Xoá nháp (⌃U)]  │
├─────────────────────────────────────────┤
│ Opus 5.5 · ctx 32% · +2710 -159 · bypass▾│ ← Chân TUI 7 dòng nén còn 1 thanh 28px
├─────────────────────────────────────────┤
│ [Phím|Mẫu] [⇄ Quyền] [Esc] [Tab] [⌫]…  │  ← Thanh công cụ gọn (Phase 3)
│ [ Nhập câu trả lời...         ] [🎤][Gửi]│
└─────────────────────────────────────────┘
```

---

## 3. Kiến trúc kỹ thuật chi tiết

### 3.1. Bộ phân đoạn màn hình thuần túy `app/phone/src/term-blocks.ts` (không side-effect, 100% unit-testable)
Đầu vào: `(rows: string[], styles: (Run[] | null)[], ctx: { kind: string; recentSent?: string[] })`.
Đầu ra: `ParsedTerminal`:
```ts
export interface ParsedTerminal {
  /** Các khối nội dung chính theo thứ tự thời gian (đã tách bỏ chân TUI). */
  blocks: TermBlock[];
  /** Dòng đang chạy / suy nghĩ ở cuối (nếu có), ví dụ "Thinking · 31m 55s". */
  activity: { text: string; interruptHint?: "esc2" | "esc" } | null;
  /** Nội dung đang nằm trong ô nhập TUI trên máy tính (chỉ khác null nếu KHÔNG phải placeholder rỗng). */
  tuiDraft: { text: string; hasImages: boolean } | null;
  /** Các dòng chân trạng thái TUI đã tách ra để nén thành 1 thanh tóm tắt có thể bung ra. */
  footer: { summary: string; rawLines: { text: string; runs: Run[] | null }[] } | null;
  /** Các gợi ý phím tắt xuất hiện ở chân TUI (dùng cho Phase 3 sinh nút 1 chạm). */
  hints: ("esc2" | "esc" | "ctrl-o" | "shift-tab")[];
}

export type TermBlock =
  | { kind: "user"; lines: StyledLine[]; source: "echo" | "right_pill" | "sent" }
  | { kind: "tool"; title: StyledLine; detailLines: StyledLine[]; status: "ok" | "err" | "run" }
  | { kind: "table"; lines: StyledLine[] }
  | { kind: "code"; lines: StyledLine[] }
  | { kind: "list"; items: { marker: StyledLine; body: StyledLine[] }[] }
  | { kind: "prose"; paragraphs: StyledLine[][] }
  | { kind: "meta"; line: StyledLine }; // ví dụ "* Brewed for 46m 1s · done 19:47"
```

**Các quy tắc nhận diện chuẩn xác (có hàng rào chống nhận nhầm):**
1. **Tách vùng chân TUI (Bottom Chrome Detector)** — chỉ quét tối đa 14 dòng cuối cùng từ dưới lên:
   - Nhận diện đường kẻ ngang phân cách TUI: dòng chỉ gồm `─`, `━`, `═`, `⎯` dài ≥ 16 ký tự.
   - Nhận diện **Status Footer** dưới đường kẻ cuối: các dòng chứa chữ ký đặc trưng của Claude Code / Devin / Codex / Gemini (`bypass permissions`, `shift+tab to cycle`, `ctrl+o to expand`, `ctx `, `subagents`, `Thinking ·`, `auto-accept`, hoặc thanh nền inverse `bg !== -1` ở 3 dòng cuối).
   - Nhận diện **Ô nhập TUI (`› ...`, `❯ ...`, `❭ ...`)** nằm giữa 2 đường kẻ ngang (hoặc ngay trên Status Footer):
     - Khớp danh sách placeholder chuẩn (`Guide Devin while it works`, `Ask Devin to...`, `Try "..."`, `Type a message...`, hoặc chỉ có con trỏ / trống) → **ẩn đi** (không lặp lại ô nhập).
     - Khác placeholder (không rỗng, ví dụ `› Lên mạng nghiên cứu kĩ... [Image #8]`) → trích xuất thành `tuiDraft`! Nhận diện `[Image #N]` để gắn huy hiệu đính kèm ảnh.
   - **An toàn khi có menu hỏi quyền (`screen().prompt` đang hiển thị)**: không ẩn bất kỳ dòng nào của menu lựa chọn; `PromptCard` vẫn hoạt động nguyên vẹn.
2. **Nhận diện Input của người dùng (`kind: "user"`) trong lịch sử output**:
   - **Dạng 1 (Echo chuẩn)**: Dòng bắt đầu bằng `❯ `, `› `, `❭ ` (khớp `AGENT_TYPED` ở `crates/kelpied/src/choices.rs:70`) nằm *trên* vùng chân TUI (không phải blockquote Markdown `> `).
   - **Dạng 2 (Devin right-aligned pill — Ảnh 1 & 3)**: Dòng có ≥ 16 khoảng trắng ở đầu theo sau bởi chuỗi chữ có màu nền khác mặc định (`bg !== -1` trong `styles[i]`) hoặc kết thúc sát đường kẻ ngang ngay trên input box → cắt bỏ khoảng trắng thừa ở đầu, gộp các dòng tiếp nối cùng khối thành 1 thẻ `user` sạch sẽ!
   - **Dạng 3 (Khớp với lệnh vừa gửi từ điện thoại)**: `Composer` lưu vòng đệm 20 câu lệnh gần nhất đã gửi cho từng `sessionId` (`recentSent`); khi dòng trong terminal khớp tiền tố/toàn văn câu vừa gửi → đánh dấu `user` ngay cả với agent dùng ký hiệu prompt lạ.
3. **Nhận diện Khối Công cụ (`kind: "tool"`)**:
   - Gom nhóm các dòng liên tiếp bắt đầu bằng dấu hiệu tool call của coding CLIs: `✓ Patched`, `✓ Read`, `✓ python`, `✓ Bash`, `✓ Edit`, `⎿ Wrote`, `● Read(`, `● Bash(`, `● Updated todo list` kèm các dòng thụt lề chi tiết bên dưới (như dòng `1 # Pilot... +24 lines` ở Ảnh 4).
   - Mặc định hiển thị gọn (tối đa 3 dòng tiêu đề hoặc thu gọn phần xem trước code > 4 dòng thành nút `Xem thêm (+24 dòng)`), giữ nguyên toàn bộ màu ANSI của từng run.
4. **Chống vỡ dòng kép & Bảo toàn Bảng/Code**:
   - **Bảng (`kind: "table"`)**: Các dòng liên tiếp chứa khung hộp `┌┬┐├┼┤└┴┘│` hoặc Markdown pipe `| ... |` → giữ nguyên `white-space: pre`, bọc trong `<div class="term-hscroll">` để cuộn ngang mượt bằng 1 ngón, không bao giờ bị gãy cột.
   - **Danh sách (`kind: "list"`)**: Dòng bắt đầu bằng `1. `, `• `, `- `, `✓ 1. `, `└ ● ` → tách `marker` và `body` để trình duyệt vẽ thụt lề treo tự nhiên (`display: grid; grid-template-columns: auto 1fr`), chữ xuống dòng thẳng hàng nhau thay vì tràn ra lề trái.
   - **Reflow văn bản (`kind: "prose"`)**: Hai dòng văn bản thường liên tiếp được nối lại bằng 1 dấu cách nếu: (a) cùng thụt lề (chênh ≤ 2 dấu cách), (b) dòng trước dài ≥ 55 ký tự (gần mép cột desktop) và không kết thúc bằng dấu kết đoạn mạnh hay tiêu đề ngắn, (c) dòng sau không mở đầu bằng bullet/số/ký hiệu khung/code. Lưu ý giữ nguyên `Run[]` màu sắc khi nối dòng (cộng dồn offset UTF-16 chính xác).

### 3.2. Tích hợp vào `app/phone/src/terminal-text.tsx`, `session-view.tsx`, `prefs.ts` & `phone.css`
- Thêm tùy chọn nhớ trên máy `termViewMode` (`"smart" | "raw"`) trong `prefs.ts` (mặc định `"smart"` cho `isAgentKind(s.kind)`, luôn `"raw"` cho `shell` hoặc khi phát hiện màn hình full-screen/alt-screen thuần bảng biểu).
- Thanh chuyển nhanh siêu gọn (`Chế độ đọc` | `Raw`) đặt ngay góc trên khung terminal (hoặc trong menu nhỏ của khung), chuyển đổi tức thì 0ms không cần gửi lại dữ liệu từ daemon.
- **Phong cách thị giác Input vs Output (`phone.css`)** theo đúng bảng màu `docs/brand.md`:
  - `.term-block.user`: `border-left: 3px solid var(--accent)` (`#e8743b`), nền `color-mix(in srgb, var(--accent) 12%, var(--term-bg))`, bo góc `10px`, đệm `8px 12px`, nhãn nhỏ `Bạn` màu `--accent-text`.
  - `.term-block.tool`: nền `rgba(255, 255, 255, .035)`, viền `1px solid rgba(255, 255, 255, .08)`, cỡ chữ `0.92em`, dễ phân biệt ngay với câu trả lời chính.
  - `.term-block.prose`: màu chữ sáng sạch `--term-fg`, `line-height: 1.52`, khoảng cách đoạn `8px` để đọc tiếng Việt có dấu thoải mái.
  - `.term-draft-card`: viền `1px solid color-mix(in srgb, var(--waiting) 60%, transparent)`, nền `color-mix(in srgb, var(--waiting) 11%, var(--term-bg))`, hiện rõ tiêu đề `"Đang có bản nháp trên máy tính"` + nội dung nháp + 2 nút `44px`: **`Gửi nháp này (⏎)`** (gửi `key("enter")`) và **`Xoá nháp (⌃U)`** (gửi `key("ctrl-u")`).
  - `.term-footer-bar`: 1 dòng `min-height: 32px` (chạm `44px` với padding) ở đáy khung terminal, hiển thị tóm tắt ngắn (`Opus 5.5 · ctx 32% · +2710 -159 · bypass ▾`), bấm vào sẽ bung popover/panel xem nguyên văn 7 dòng statusline gốc.
- **Cảnh báo thông minh trong `Composer` (`composer.tsx`)**:
  - Khi `tuiDraft !== null` và người dùng nhập chữ vào `Composer` trên điện thoại, hiển thị dòng cảnh báo nhẹ ngay trên ô nhập: `"Máy tính đang có sẵn nháp chưa gửi — bấm Gửi sẽ nối vào sau nháp đó."` (giúp tránh hỏng prompt kèm ảnh `[Image #8..10]` như Ảnh 2!).

---

## 4. Kiểm thử & Nghiệm thu Phase 2

- **Fixture tests (`app/phone/src/term-blocks.test.ts`):**
  - Chụp chính xác dữ liệu dòng + `Run[]` mô phỏng 4 kịch bản thực tế:
    1. Màn hình Devin đang chạy (giống hệt Ảnh 1): nhận diện đúng khối `tool` (`✓ Patched...`), `list` (`Updated todo list 1..5`), `activity` (`Thinking · 31m 55s`, `interruptHint: "esc2"`), `user` (câu `Tiếp tục công việc...` căn phải được cắt khoảng trắng thừa!), ẩn placeholder `› Guide Devin while it works`, nén `footer` thành 1 dòng.
    2. Màn hình Claude Code đang rảnh có nháp + ảnh (giống hệt Ảnh 2): reflow sạch đoạn văn tiếng Việt không còn dòng mồ côi `trên BHO.`, giữ bảng nguyên vẹn trong `table`, tách đúng `meta` (`Brewed for 46m 1s · done 19:47`), tách đúng `tuiDraft` (`Lên mạng nghiên cứu kĩ... [Image #8..10]`, `hasImages: true`), nén 7 dòng statusline thành `Opus 5.5 · ctx 32% · +2710 -159 · bypass`.
    3. Màn hình có menu chọn `1. Yes / 2. No` (`PromptCard` đang mở): không ẩn/cắt nhầm dòng menu.
    4. Màn hình `shell` (PowerShell / bash / `git status` / `htop`): mặc định `Raw`, không reflow bậy output bảng cột.
  - Kiểm tra bảo toàn màu ANSI (`Run[]`) sau khi nối dòng reflow (không lệch độ dài UTF-16 với tiếng Việt có dấu & emoji).
- **Visual Tour (`scripts/e2e/phone_tour.py`):**
  - Chụp ảnh trước/sau trên iPhone 390×844 (Light + Dark, VI + EN), kiểm tra 0 phần tử tràn ngang ngoài `.term-hscroll`, 0 nút chạm < 44px, độ tương phản nhãn `Bạn` và chữ trên thẻ Draft ≥ 4.5:1.
