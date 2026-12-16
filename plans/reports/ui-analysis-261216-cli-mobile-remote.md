# Báo cáo phân tích giao diện Coding CLI & Mobile Remote (2026-12-16)

**Phạm vi khảo sát:** 4 ảnh chụp thực tế của người dùng trên bản phát hành `0.1.48` (`origin/master` @ `ed7998b1`), đối chiếu trực tiếp tới mã nguồn `app/phone/src/`, `app/src/`, và `crates/kelpied/src/`.

- **Ảnh 1 (Mobile — Devin đang chạy):** Phiên `devin.exe: Tiếp tục công ...` (`Đang làm · devin · ai-affiliate`) trên iPhone (giao diện sáng, khung terminal tối).
- **Ảnh 2 (Mobile — Claude Code đang rảnh):** Phiên `Kiếm tiền video dài và Sh...` (`Rảnh · claude · ai-affiliate`) trên iPhone.
- **Ảnh 3 (Desktop — Devin Coding CLI):** Pane đơn `Devin · devin.exe: Tiếp tục công việc còn đang dở` chạy trên `xterm.js`.
- **Ảnh 4 (Desktop — Claude Code Coding CLI):** Pane đơn `Claude · Kiếm tiền video dài và Shorts` chạy trên `xterm.js`, kèm thanh trạng thái của Claude Code xếp chồng ngay trên thanh trạng thái của Kelpie.

---

## 1. Phân tích trực quan từ 4 ảnh chụp thực tế

### 1.1. Vấn đề nhận diện Input vs Output (cả Mobile lẫn Desktop CLI)

| Hiện tượng quan sát trên ảnh | Ảnh minh chứng | Nguyên nhân trong mã nguồn (`origin/master`) | Hệ quả với người dùng |
|---|---|---|---|
| **Input của người dùng chìm hẳn vào Output của agent** | Ảnh 1, 2, 3, 4 | Trên terminal TUI, câu người dùng gõ (`› Lên mạng nghiên cứu kĩ...` ở Ảnh 2 & 4) dùng chung màu chữ `#d7dce6` và nền `#141823` với hàng chục dòng output phía trên, chỉ ngăn cách bằng đường kẻ ngang mảnh `────`. Ở Ảnh 3 (Devin Desktop), câu lệnh trước của người dùng (`Tiếp tục công việc còn đang dở trong ph…`) nằm ở góc phải dưới với nền xám đậm gần trùng màu nền terminal (tương phản nền ~1.15:1). | Khi cuộn đọc phiên dài, người dùng không phân biệt được đâu là mốc bắt đầu lượt hỏi (Input), đâu là câu trả lời chính (Output), đâu là log công cụ (`✓ Patched`, `⎿ Wrote`). |
| **Input căn phải của Devin bị vỡ dòng kỳ dị trên Mobile** | Ảnh 1 vs Ảnh 3 | Trên Desktop (~115 cột), Devin đẩy câu lệnh của người dùng sang mép phải bằng ~75 khoảng trắng đầu dòng. `crates/kelpied/src/vt.rs:253-312` (`tail_lines`) giữ nguyên toàn bộ khoảng trắng đầu dòng đó. Khi đưa sang màn hình điện thoại (~45 cột), chuỗi khoảng trắng đẩy chữ `Tiếp tục` ra sát mép phải dòng 1 rồi rớt `công việc còn đang dở trong ph…` sang đầu dòng 2. | Câu Input của chính người dùng trông như một dòng văn bản bị lỗi căn lề của hệ thống, mất hoàn toàn ngữ nghĩa là "tin nhắn người dùng đã gửi". |
| **Xuất hiện 2 ô nhập liệu cùng lúc trên Mobile & nguy cơ nối dính vào bản nháp (Draft) trên Desktop** | Ảnh 1, 2, 4 | Bên trong khung terminal đen của Mobile vẫn hiển thị nguyên ô nhập TUI của agent (`› Guide Devin while it works` ở Ảnh 1; bản nháp chưa gửi `› Lên mạng nghiên cứu kĩ... không[Image #8] [Image #9] [Image #10]` ở Ảnh 2 & 4). Ngay bên dưới khung đen lại là ô `Nhập câu trả lời...` của điện thoại (`app/phone/src/composer.tsx:157`). | 1) Người dùng mới dễ bấm nhầm vào dòng `› Guide Devin...` trong khung đen (không gõ được). 2) Nguy hiểm hơn: ở Ảnh 2, dòng nhập trên máy tính đang có sẵn nháp kèm 3 ảnh `[Image #8..10]`; nếu người dùng gõ trên điện thoại và bấm `Gửi`, daemon sẽ chèn nối tiếp văn bản mới vào sau `[Image #10]` rồi nhấn `Enter` mà điện thoại không hề cảnh báo trước. |
| **Vỡ dòng kép ("cầu thang chữ mồ côi") ở văn bản tiếng Việt trên Mobile** | Ảnh 2 | Agent CLI ngắt dòng cứng (`\r\n`, không có cờ `Flags::WRAPLINE` của PTY) theo độ rộng pane máy tính (~105–115 cột) kèm thụt đầu dòng 2–4 dấu cách. Lên `<pre class="screen">` của điện thoại (`phone.css:235`, `white-space: pre-wrap`), mỗi dòng 108 ký tự bị ngắt lần thứ hai ở cột ~50, tạo ra hàng loạt dòng mồ côi chỉ có 2–4 từ (`trên BHO.`, `cho khung A, rồi chuyển sang...`). Danh sách cây (`✓ 1..5` ở Ảnh 1) khi xuống dòng bị tràn ra sát lề trái cột 0. | Đọc báo cáo dài bằng tiếng Việt trên điện thoại rất mỏi mắt, cấu trúc danh sách và bảng ASCII bị xô lệch. |
| **Thiếu vạch đánh dấu lượt hỏi (Prompt/Turn markers) trên Desktop CLI** | Ảnh 3, 4 | `app/src/lib/terminal-host.ts:219-228` (`markPrompt`) chỉ ghi nhận marker khi `buffer.active.type === "normal"` **và** chỉ khi người dùng nhấn `\r` trực tiếp trong phiên `xterm` hiện tại. Các CLI chạy ở `alt-screen` (`?1049h` như nhiều chế độ TUI của Devin/Claude/OpenCode), hoặc câu lệnh gửi từ Mobile / từ `Composer`, không tạo marker nào; bản thân `xterm` cũng không vẽ vạch màu bên lề hay ghim câu hỏi hiện tại lên đầu khung. | Trên màn hình 50–80 dòng chữ đơn sắc (Ảnh 3, 4), người dùng mất phương hướng không biết agent đang trả lời cho yêu cầu nào và không nhảy nhanh giữa các lượt hỏi được. |

---

### 1.2. Quá tải thanh công cụ / Statusline (Chrome Overload)

1. **Trên Mobile (Ảnh 1 & 2) — Mất 35% màn hình khi chưa mở phím và ~73% khi mở bàn phím ảo:**
   - `header#top` (`56px`) + dải `.takeover-entry` chứa duy nhất nút `"Xem màn hình máy tính"` (`56px`, `phone.css:270`) + cụm `.composer` 3 tầng cố định (`KeyBar` 44px + `QuickChips` 44px + `SendRow` 44px + padding/gap ≈ `170px`) = **282px khung cố định** trên màn hình iPhone 844px.
   - Bên trong khung terminal đen còn lại, **riêng phần chân trang TUI của Claude Code (Ảnh 2)** (`✦ Opus 5.5... D:\Works\ai-affiliate...`, `ctx 32% of 1000k...`, `▸▸ bypass permissions on`) bị gói dòng thành **7 dòng màu nổi bật** (nền tím/xanh dương inverse), chiếm thêm ~35% diện tích khung đen.
   - **Khi bàn phím iOS bật lên (~336px):** Phần hiển thị thực tế để đọc nội dung trả lời của agent chỉ còn lại một khe hẹp vài dòng — mà phần lớn khe hẹp đó lại bị chính phần chân TUI 5–7 dòng che khuất.
2. **Trên Desktop (Ảnh 4) — Trùng lặp 2 thanh trạng thái sát nhau ở đáy cửa sổ:**
   - Chân TUI của Claude Code đã in đầy đủ `ctx 32% of 1000k | 5h 2% ↻ 4h40m | 7d 19% ↻ 6d6h | cache 47m | +2710 -159`.
   - Ngay sát dưới đó 10px, `status-bar.tsx` của Kelpie lại hiển thị thêm một dải dày đặc các thanh tiến độ quota tương tự (`2% 4h27 | 5h ─── | 2% 3h32 | 5h ─── | 22% 10m | W ─── 84% 5d18h | Cost | RAM 2.4 GB | 16.0 GB free | switch 22 ms | 4 sessions`), gây nhiễu thị giác ngay dưới vùng mắt người dùng đang gõ lệnh.
3. **Các phím tắt gợi ý trong TUI không bấm trực tiếp được trên Mobile:**
   - Ảnh 1 hiển thị `: Thinking · 31m 55s (esc twice to interrupt)` và `ctrl+o to expand edits`.
   - Ảnh 2 hiển thị `▸▸ bypass permissions on (shift+tab to cycle)`.
   - Người dùng trên điện thoại phải tự đọc chữ tiếng Anh nhỏ trong terminal rồi tự dịch sang thao tác bấm phím `Esc` 2 lần liên tiếp, hoặc bấm `Ctrl` → mở bàn phím gõ `o`, hoặc tìm `⇧Tab` trên thanh phím; hơn nữa phím `⌫` (`backspace`) đã có trong `crates/kelpied/src/mobile/verbs.rs:267` nhưng lại chưa được đưa ra `KEY_IDS` (`app/phone/src/prefs.ts:83`).

---

## 2. Chẩn đoán gốc rễ lỗi: "Khi bấm giữa bàn phím và giao diện remote, bàn phím bị nhảy lên xuống rất khó điều khiển"

Qua kiểm tra từng dòng sự kiện DOM/WebKit/Blink trong mã nguồn `origin/master` (kể cả sau bản sửa PR #211 `e2bd6089`), có **6 nguyên nhân kỹ thuật trực tiếp** khiến bàn phím ảo liên tục bật lên – tụt xuống ngoài ý muốn ở cả **Remote Screen (`ScreenView`)**, **Browser Takeover (`PaneTakeover`)**, và **Mobile Session View (`SessionView`)**:

### Nguyên nhân gốc #1 (Nghiêm trọng nhất — `screen-view.tsx:580-591, 857`): Chạm vào màn hình remote làm `blur` ô nhập chữ
- Trong `ScreenView`, khi người dùng đang mở bàn phím ảo (`document.activeElement === textField`) để gõ chữ lên máy tính từ xa, họ chạm vào vùng hình ảnh máy tính (`.takeover-screen.screen-canvas`) để click sang ô input khác, đóng popup, cuộn mã, hoặc rê chuột trackpad.
- Hàm `down(e: PointerEvent)` tại `app/phone/src/screen-view.tsx:580` **không gọi `e.preventDefault()`**, và `holdPageStill` (`app/phone/src/screen-page-guard.ts:25`) chỉ chặn `touchstart` khi `touches.length > 1` (chụm 2 ngón).
- Hệ quả tức thì trên iOS & Android: Cú chạm 1 ngón lên `<div class="screen-canvas">` kích hoạt hành vi mặc định của trình duyệt là **rút focus khỏi `<textarea ref={textField}>` (`blur` / `focusout`)**.
  1. Bàn phím ảo lập tức **tụt xuống ~336px**.
  2. `.screen-live` nhảy chiều cao từ ~508px lên 844px, khung hình máy tính phóng to và dịch chuyển vị trí đúng lúc ngón tay vừa nhấc lên hoặc chuẩn bị click đúp!
  3. Ngay sau khi click xong ô nhập trên PC, người dùng chạm lại vào ô gõ chữ hoặc bấm các nút ký tự `/`, `@`, `~` (`CHAR_KEYS` tại `screen-view.tsx:978` gọi `insert(c)` → `keepTyping()` → `textField.focus()`) → bàn phím ảo lại **bật ngược lên +336px**, thu nhỏ khung hình máy tính lại!
  4. Cứ mỗi chu kỳ *"chạm màn hình PC để trỏ chuột → chạm thanh phím để gõ"*, bàn phím nhảy xuống rồi nhảy lên 336px liên tục.

### Nguyên nhân gốc #2 (`screen-page-guard.ts:46-71`): Dao động trạng thái `keyboardRoom` giữa `visualViewport` và `clientHeight` (đặc biệt trên Android & cuối animation iOS)
- Hàm `keyboardRoom` hiện viết:
  ```ts
  return vv.scale <= 1.01 && vv.height < clientHeight - 80
    ? { top: Math.max(0, vv.offsetTop), height: vv.height }
    : null;
  ```
- **Trên Android Chrome / WebView:** Khi bàn phím ảo mở lên, ở frame đầu tiên `visualViewport.height` giảm trước (ví dụ `850 → 520` trong khi `documentElement.clientHeight` vẫn là `850`) → `520 < 850 - 80` = `true` (`keyboard()` bật). Chỉ vài chục ms sau, layout viewport co theo khiến `clientHeight` cũng xuống `520` → `520 < 520 - 80` = **`false`** → `keyboard()` bị lật ngược về `null` ngay khi bàn phím vẫn đang mở! Điều này làm nút `[data-screen-acc-menu]` trong `.takeover-text` biến mất/xuất hiện giật cục và nút tròn `.screen-fab` bật tắt liên tục.
- **Trên iOS Safari:** Khi bàn phím đang trượt xuống nhưng chưa đóng hẳn (80px cuối), `!room` đã thành `true` và gọi ngay `win.scrollTo(0, 0)` giữa chừng animation của WebKit, gây giật khung hình; đồng thời `watchKeyboard` gắn trực tiếp vào `focusin`/`focusout` trước khi `visualViewport.height` kịp cập nhật.

### Nguyên nhân gốc #3 (`screen-view.tsx:957, 978, 981, 984, 996`): Chạm khe hở hoặc nút `disabled` làm sập bàn phím; chạm chip khi phím đang đóng lại tự ý bật bàn phím
- Tại `screen-view.tsx:957`:
  `if (target !== textField && target.closest("button")) e.preventDefault();`
  - Nếu ngón tay chạm trúng **khe hở 4–6px giữa các nút nhỏ 36px**, chạm vào vùng đệm `.screen-keys`, hoặc chạm vào nút Gửi khi đang `disabled={!text()}` (sự kiện rơi xuống `<form class="takeover-text">`), `target.closest("button")` trả về `null` → không có `preventDefault()` → **`textField` mất focus và bàn phím sập xuống ngay lập tức**.
- Ngược lại, khi bàn phím ảo đang **đóng** (chỉ mở thanh công cụ 1 dòng ở đáy để nhìn màn hình rộng), nếu người dùng bấm `/`, `@`, `~`, `QuickChips`, `Earlier text`, hoặc `Hide`, hàm `insert()` / `keepTyping()` luôn gọi cứng `textField.focus({ preventScroll: true })`, **ép bàn phím ảo bật tung lên** dù người dùng không hề chạm vào ô nhập chữ!

### Nguyên nhân gốc #4 (`pane-takeover.tsx:101-112`): Chế độ điều khiển trình duyệt (Browser Pane Takeover) không có bất kỳ cơ chế giữ focus hay `visualViewport` nào
- Các nút trên `.keybar` (`Tab`, `Shift+Tab`, `Enter`, `Esc`, `Backspace`, mũi tên), nút `"Type it"` và khung ảnh `.takeover-screen` đều không chặn `pointerdown` gây `blur`, cũng không theo dõi `visualViewport`. Bấm `Tab` để chuyển sang ô mật khẩu rồi gõ tiếp sẽ làm bàn phím sập xuống rồi bật lên mỗi lần chạm.

### Nguyên nhân gốc #5 (`session-view.tsx`, `key-bar.tsx:67,73`, `composer.tsx:131,163,294,404`): Bàn phím nhảy ngay trong giao diện phiên CLI / Chat trên Mobile
- `key-bar.tsx:67, 73` dùng `onMouseDown={(e) => e.preventDefault()}` thay vì `onPointerDown` (trên thiết bị cảm ứng, `pointerdown`/`touchstart` xảy ra trước; nếu chạm trượt nhẹ hoặc chạm khe 6px giữa các phím `.key`, sự kiện `mousedown` tổng hợp không chặn kịp việc `textarea` bị `blur`).
- Nút **`Gửi` (`Send`)** trong cả `Composer` (`composer.tsx:163`) và `ChatComposer` (`composer.tsx:404`) **không có `onPointerDown` giữ focus**: cứ mỗi lần gõ xong câu lệnh và bấm `Gửi`, `<textarea>` bị `blur` làm bàn phím tụt xuống; muốn gõ câu tiếp theo hoặc gõ phím tắt lại phải chạm mở bàn phím lên.
- `QuickChips` (`quick-chips.tsx:43` → `composer.tsx:131` `putChip`): Chạm 1 lần vào các chip như `yes`, `no`, `continue`, `/clear`, `/compact` khi bàn phím đang đóng sẽ chèn chữ vào ô **và gọi `box.focus()`** (lại thiếu cả `{ preventScroll: true }`), làm bàn phím bật vọt lên +336px; người dùng bấm `Gửi` xong bàn phím lại sập xuống -336px!

### Nguyên nhân gốc #6 (`phone.css:82-84, 145`): iOS Safari đẩy trôi toàn bộ Header và phần trên Terminal khi mở bàn phím trong `SessionView`
- `html, body { height: 100dvh; overflow: hidden; }` hoạt động trên Android khi layout co lại, nhưng **trên iOS Safari / Home Screen PWA, `100dvh` không co lại khi bàn phím ảo xuất hiện**. Thay vào đó, WebKit dịch chuyển `visualViewport.offsetTop` đẩy toàn bộ trang lên ~336px để lộ `<textarea>`, làm **biến mất hoàn toàn thanh Header (`#top`)** và cắt cụt 336px đầu của khung terminal `<pre class="screen">` / `.chat-log`. Khi người dùng chạm qua lại giữa khung terminal và vùng phím, WebKit cuộn giật `visualViewport` lên xuống rất khó kiểm soát.

---

## 3. Định hướng kiến trúc giải pháp (5 trụ cột tối ưu)

Để giải quyết triệt để các vấn đề trên mà **giữ nguyên toàn bộ bất biến kiến trúc của Kelpie** (binary PTY stream trên desktop, single-writer cho chat, closed verb table cho mobile, không dùng animation lặp gây tốn CPU theo `docs/brand.md`), kế hoạch tối ưu được chia thành **5 Phase độc lập, tuần tự và kiểm thử được từng bước**:

1. **Phase 1 — Khóa ổn định bàn phím ảo & đồng bộ Visual Viewport toàn cục (P0):**
   - Tách bạch rõ 2 trạng thái: **(A) Thanh phím tắt nhanh mở (Bar Open)** và **(B) Bàn phím ảo hệ điều hành đang bật & ghim (Soft Keyboard Pinned)**.
   - Khi bàn phím ảo đang bật trong `ScreenView` / `PaneTakeover`, chạm hoặc rê chuột 1 ngón trên `.screen-canvas` và toàn bộ vùng đệm/nút trong `.composer` **giữ nguyên focus ở `textField`** (bàn phím đứng yên tuyệt đối, không bao giờ tự sập khi người dùng click sang ô khác trên màn hình máy tính). Bổ sung nút **`⌨↓` (Ẩn bàn phím)** rõ ràng ngay cạnh ô nhập để người dùng chủ động hạ bàn phím khi cần xem toàn màn hình.
   - Viết lại bộ theo dõi `watchKeyboard` với ngưỡng trễ (hysteresis) theo chiều cao chuẩn (`baselineHeight`) tách riêng `keyboardOpen` (trạng thái UI) và `viewportBox` (khung tọa độ thực của `visualViewport`), xử lý mượt cả Android (co `clientHeight`) lẫn iOS (co `visualViewport.height` + dịch `offsetTop`), áp dụng thống nhất cho cả `ScreenView`, `PaneTakeover` và `SessionView` (giữ `header#top` luôn đứng yên phía trên vùng đọc khi mở phím trên iOS).
   - Giữ focus ổn định khi bấm `Gửi`, `KeyBar`, `Stop` trong `SessionView`; không tự ý bật bàn phím khi bấm `QuickChips` hoặc `CHAR_KEYS` lúc bàn phím đang đóng.

2. **Phase 2 — Phân tách trực quan Input / Output / Tool / Chân TUI trên Mobile CLI (P0):**
   - Xây dựng tầng phân đoạn hiển thị `app/phone/src/term-blocks.ts` cho các phiên coding agent (`isAgentKind`), có nút chuyển nhanh **`Chế độ đọc` (mặc định cho agent) ↔ `Raw TUI` (mặc định cho shell/full-screen)**:
     - **Khối Input của người dùng (`.term-turn-user`)**: Nhận diện câu lệnh người dùng (qua tiền tố echo `❯`/`›`/`❭`, câu lệnh căn phải của Devin đã cắt bỏ khoảng trắng thừa, và lịch sử câu lệnh vừa gửi), hiển thị nổi bật với **vạch dọc màu cam đất Kelpie Rust (`3px solid var(--accent)`), nền ấm dịu và nhãn `Bạn`**.
     - **Cảnh báo & Thẻ Bản Nháp TUI (`.term-draft-card`)**: Nếu ô nhập TUI ở cuối màn hình máy tính đang chứa sẵn bản nháp chưa gửi (như `[Image #8..10]` ở Ảnh 2), tách riêng thành thẻ cảnh báo màu hổ phách kèm nút **`Gửi nháp này (Enter)`** / **`Xoá dòng nháp (Ctrl+U)`**, ngăn lỗi gửi đè văn bản từ điện thoại. Nếu ô nhập TUI chỉ là placeholder rỗng (`› Guide Devin...`), ẩn dòng placeholder trùng lặp đó đi.
     - **Thu gọn Chân TUI 5–7 dòng thành dải trạng thái 1 dòng (`.term-footer-chip`)**: Gom cụm `Opus 5.5 · ctx 32% · +2710 -159 · bypass` hoặc `GPT-6.3 Astra · bypass · 6 subagents` thành **1 thanh 28px gọn gàng** (chạm để mở rộng xem đầy đủ), trả lại ngay 6–7 dòng không gian đọc.
     - **Chống vỡ dòng kép & bảo toàn bảng/code**: Nối mượt các dòng văn bản tiếng Việt bị ngắt cứng theo cột máy tính, tạo thụt lề treo (hanging indent) cho danh sách số/cây, và bọc riêng các bảng ASCII (`┌─┐`, `|---|`) / khối code trong khung cuộn ngang độc lập để bảng không bao giờ vỡ nát trên màn hình hẹp.

3. **Phase 3 — Thao tác Remote siêu tốc bằng một tay & Thu gọn 35%+ khung cố định trên Mobile (P1):**
   - Đưa lối vào `"Màn hình máy tính"` / `"Trình duyệt"` từ dải `.takeover-entry` 56px lên thẳng nút biểu tượng gọn trên thanh Header của phiên (tiết kiệm **56px** chiều cao dọc).
   - Hợp nhất 2 hàng `KeyBar` + `QuickChips` thành **1 thanh công cụ thích ứng (Adaptive Action Bar)** có chuyển tab nhanh `Phím` / `Câu mẫu` (tiết kiệm thêm **~48px** chiều cao dọc, tổng cộng thu hồi **>100px** cho vùng đọc nội dung!).
   - **Tự động sinh nút bấm 1 chạm từ gợi ý TUI đang hiển thị**: Khi màn hình agent xuất hiện `(esc twice to interrupt)` → hiện ngay chip **`⏹ Ngắt (Esc×2)`**; xuất hiện `ctrl+o to expand` → hiện **`⤢ Chi tiết (Ctrl+O)`**; xuất hiện `shift+tab to cycle` → hiện **`⇄ Quyền (⇧Tab)`**. Bổ sung phím **`⌫` (`backspace`)** và dải phím tắt phụ **`C · O · U · L · D · Z`** bật ngay khi bấm `Ctrl` (gửi tổ hợp `Ctrl+chữ` chỉ với 2 chạm mà không cần mở bàn phím ảo!).
   - **Chuyển phiên nhanh trong tầm ngón cái**: Chạm vào tên phiên trên Header mở ngay danh sách chuyển nhanh giữa các agent đang chạy/đang chờ (`Devin ↔ Claude`) bằng một tay; thêm nút nổi **`↑ Câu hỏi trước` · `↓ Cuối trang`** khi cuộn đọc terminal dài.

4. **Phase 4 — Tối ưu giao diện Coding CLI trên Desktop: Tách Input/Output, Thanh ghim câu hỏi & Điều hướng Turn (P1):**
   - **Thanh ghim câu lệnh gần nhất (Pinned Prompt Strip)** ở mép trên `TerminalPane` (tương tự `ChatPane`): Luôn hiển thị gọn câu lệnh người dùng đang chạy / vừa gửi kèm trạng thái & thời gian thực thi, nút nhảy **`↑/↓` giữa các lượt hỏi**, và nút chuyển nhanh sang **Chat View** (với Claude/Codex) hoặc mở **Khung nhập tách biệt**.
   - **Vạch đánh dấu lượt hỏi bên lề phải (Prompt Gutter & Scrollbar Ticks)**: Ghi nhận mốc gửi lệnh từ cả bàn phím `xterm`, `Composer`, lẫn từ **điện thoại** (hoạt động cho cả normal buffer và lịch sử phiên của agent TUI), hiển thị vạch cam Kelpie Rust trên thanh cuộn có preview khi rê chuột.
   - **Chế độ Khung nhập cố định dưới đáy Pane (Docked Composer)**: Cho phép ghim `Composer` thành vùng Input độc lập dưới đáy `TerminalPane` (hỗ trợ hoàn chỉnh Telex/VNI, nhiều dòng, `@file`/`@diff`, dán ảnh), tách hẳn vùng gõ (Input) khỏi màn hình log terminal (Output).
   - **Khử trùng lặp thanh trạng thái đáy (Status Bar Deduplication)**: Thu gọn các thanh đo quota chi tiết trên `status-bar.tsx` của Kelpie thành chip tóm tắt gọn khi pane đang focus đã hiển thị statusline quota của agent (như Ảnh 4).

5. **Phase 5 — Tăng tốc điều khiển Remote Screen & Browser Takeover chuyên sâu (P2):**
   - **Đổi nhanh cửa sổ / màn hình ngay trong phiên Live** (chuyển giữa `Màn hình chính`, `Kelpie`, `VS Code`, `Trình duyệt` trong 2 chạm mà không phải tắt phiên mở lại Picker).
   - **Cuộn mượt khi đang phóng to (Zoomed Scroll)**: Giải quyết điểm nghẽn hiện tại (phải `Fit` thu nhỏ mới cuộn 2 ngón được) bằng thanh cuộn trượt nhanh bên mép phải (Quick Scroll Rail) và chế độ khóa cuộn 2 ngón ngay ở mức zoom 2×–4×.
   - **Dán nguyên khối qua Clipboard máy tính (`Paste Block`)**: Dán đoạn mã nhiều dòng hoặc chuỗi dài vào IDE/terminal từ xa thông qua clipboard + `Ctrl+V`/`⌘V` nguyên tử (< 50ms), tránh lỗi tự thụt dòng (auto-indent) của IDE khi gõ từng ký tự.

---

## 4. Tham chiếu bộ kế hoạch chi tiết

Toàn bộ lộ trình triển khai, đặc tả file/hàm, tiêu chí nghiệm thu và kịch bản kiểm thử tự động (Vitest + Cargo test + Playwright mobile tour / E2E trên daemon cô lập) được lưu tại:
- Kế hoạch tổng thể: [plans/261216-1140-cli-mobile-remote-ux/plan.md](../261216-1140-cli-mobile-remote-ux/plan.md)
- Phase 1 (Ổn định bàn phím & Viewport): [phase-01-keyboard-stability-and-viewport-lock.md](../261216-1140-cli-mobile-remote-ux/phase-01-keyboard-stability-and-viewport-lock.md)
- Phase 2 (Phân tách Input/Output & Chế độ đọc Mobile CLI): [phase-02-mobile-cli-structured-blocks-and-io-clarity.md](../261216-1140-cli-mobile-remote-ux/phase-02-mobile-cli-structured-blocks-and-io-clarity.md)
- Phase 3 (Thao tác nhanh một tay & Thu gọn khung Mobile): [phase-03-mobile-fast-remote-controls-and-compact-chrome.md](../261216-1140-cli-mobile-remote-ux/phase-03-mobile-fast-remote-controls-and-compact-chrome.md)
- Phase 4 (Desktop Coding CLI Input/Output, Pinned Prompt & Docked Composer): [phase-04-desktop-coding-cli-io-markers-and-turn-rail.md](../261216-1140-cli-mobile-remote-ux/phase-04-desktop-coding-cli-io-markers-and-turn-rail.md)
- Phase 5 (Tối ưu tốc độ Remote Screen: Đổi cửa sổ, Cuộn khi Zoom & Clipboard): [phase-05-remote-screen-ergonomics-and-clipboard-bridge.md](../261216-1140-cli-mobile-remote-ux/phase-05-remote-screen-ergonomics-and-clipboard-bridge.md)
