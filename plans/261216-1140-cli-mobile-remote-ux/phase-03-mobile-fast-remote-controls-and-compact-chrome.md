# Phase 3: Thao tác nhanh một tay & Thu gọn khung trên Mobile

**Ưu tiên:** P1 (giải quyết yêu cầu *"Tối ưu thêm các trải nghiệm khi dùng remote sao cho thuận tiện nhất cho người dùng và người dùng có thể thao tác nhanh"* và thu hồi diện tích màn hình quý giá trên điện thoại).
**Tầng ảnh hưởng:** Phone client (`app/phone/src/`), locale `app/src/locales/vi/phone.json`. Không thay đổi wire/daemon (tận dụng toàn bộ các phím mà `crates/kelpied/src/mobile/verbs.rs:246-278` đã hỗ trợ sẵn: `backspace`, `ctrl-o`, `ctrl-u`, `ctrl-l`, `ctrl-d`, `ctrl-z`, `esc`, `shift-tab`, `enter`!).
**Phụ thuộc:** Phase 1, Phase 2.
**Ước lượng:** 2 ngày.

---

## 1. Phân tích nút thắt thao tác & diện tích trên Ảnh 1 & Ảnh 2

1. **Dải `.takeover-entry` chiếm trọn 56px chiều cao chỉ cho 1 nút `"Xem màn hình máy tính"`**: xuất hiện cố định ở mọi phiên, đè diện tích đọc terminal.
2. **Cụm đáy `.composer` xếp chồng 3 hàng cố định (`KeyBar` + `QuickChips` + `SendRow` ≈ 170px)**: chiếm quá nhiều diện tích ngay cả khi người dùng chỉ đang đọc output hoặc chỉ cần gõ văn bản.
3. **Thiếu nút 1 chạm cho thao tác hay dùng nhất của Coding CLI**:
   - Đang chạy (`Thinking · 31m 55s (esc twice to interrupt)` ở Ảnh 1): phải bấm `Esc` 2 lần thủ công.
   - Mở rộng diff/edit (`ctrl+o to expand edits` ở Ảnh 1 & 3): phải bật `Ctrl`, mở bàn phím ảo, gõ `o` — tốn 3 bước và bật bàn phím lên 336px!
   - Đổi chế độ quyền (`shift+tab to cycle` ở Ảnh 2): phải tìm `⇧Tab`.
   - Xoá ký tự trên dòng lệnh máy tính: `backspace` đã tồn tại trong `verbs.rs:267` nhưng chưa có trong `KEY_IDS` (`prefs.ts:83`).
4. **Hành vi `QuickChips` chậm & dễ gây nhảy phím**: chạm 1 lần chỉ chèn vào ô rồi bắt bấm `Gửi`; giữ 500ms để gửi thẳng thì không có chỉ dẫn trực quan nào trên màn hình cảm ứng.
5. **Chuyển giữa các phiên đang chạy (`Devin ↔ Claude`) phải vươn ngón cái lên góc trên-trái (`<` Back)**: trên iPhone 6.1"–6.7", thao tác 1 tay rất bất tiện khi quản lý 3–4 agent cùng lúc.

---

## 2. Thiết kế tối ưu

### 2.1. Thu hồi +56px ở vùng trên: Chuyển nút `"Màn hình máy tính"` & `"Trình duyệt"` lên Header
- Trong `app/phone/src/app.tsx` (`header#top`):
  - Khi đang mở một phiên (`openId()`) và thiết bị có quyền `canSeeScreen()` hoặc `canTakeOver()`:
    - Hiển thị 1 nút biểu tượng `44×44px` gọn gàng ngay bên trái `⚡` Boost (`<Icon name="screen" size={22} />`, `aria-label="Xem màn hình máy tính"`). Nếu cả `canTakeOver()` và `canSeeScreen()` đều khả dụng, chạm vào mở menu nhanh 2 lựa chọn (Màn hình máy tính / Ô trình duyệt) hoặc mở thẳng Picker nếu chỉ có 1 quyền.
  - Gỡ bỏ dải `.takeover-entry` chiếm 56px trong `session-view.tsx` (vẫn giữ lối vào lớn trên trang Inbox `.entry` như cũ!).
  - Thêm chấm màu trạng thái (`working` xanh ngọc / `waiting` hổ phách / `done` xanh lá / `idle` xám) ngay trước chữ `Đang làm` / `Rảnh` trong `.subtitle` của Header để nhận biết trạng thái phiên ngay lập tức.

### 2.2. Thu hồi +48px ở vùng dưới: Hợp nhất 1 hàng Adaptive Action Deck (`KeyBar` + `QuickChips` + Gợi ý TUI)
Thay vì xếp cứng 2 hàng 44px (`KeyBar` + `QuickChips`) trên ô nhập, gom thành **1 hàng công cụ thích ứng** (chiều cao vùng thị giác ~38px, vùng chạm đủ `44px` nhờ transparent hit padding) với nút chuyển chế độ nhỏ ở đầu hàng:
```text
Khi ở tab [Phím] (mặc định cho Terminal):
[Mẫu⇄] │ [⏹ Ngắt] [⤢ Chi tiết] │ [Ctrl] [Esc] [Tab] [⇧Tab] [⌫] [↑] [↓] [⏎]

Khi chạm [Ctrl] (Ctrl armed — KHÔNG cần bật bàn phím ảo!):
[✕ Ctrl] │ [C · Dừng] [O · Mở rộng] [U · Xoá dòng] [L · Dọn] [D · Thoát] [Z]

Khi chuyển sang tab [Mẫu] (Quick Chips):
[Phím⇄] │ [continue ▸] [yes ▸] [no ▸] [/compact ▸] [/clear ▸] [@ +] [✎]
```

**Chi tiết hành vi thông minh:**
1. **Dynamic Context Pills (từ `ParsedTerminal.hints` của Phase 2)**:
   - Khi `hints` chứa `"esc2"` (ví dụ `(esc twice to interrupt)` ở Ảnh 1): ghim chip nổi bật màu cảnh báo nhẹ **`⏹ Ngắt`** ở đầu dải phím — bấm 1 chạm gửi `esc`, nghỉ `120ms`, gửi `esc` (có phản hồi trạng thái `"Đã gửi Esc×2"`).
   - Khi `hints` chứa `"ctrl-o"` (`ctrl+o to expand edits`): hiện chip **`⤢ Chi tiết`** → gửi trực tiếp `sendKey(id, "ctrl-o")`.
   - Khi `hints` chứa `"shift-tab"` (`shift+tab to cycle`): hiện chip **`⇄ Quyền`** → gửi `sendKey(id, "shift-tab")`.
2. **Ctrl Quick-Chord Overlay (Gửi `Ctrl+chữ` chỉ với 2 chạm, 0 lần bật bàn phím ảo)**:
   - Khi người dùng bấm `Ctrl` (`ctrlArmed() === true`), thanh phím tạm chuyển sang dải tổ hợp hay dùng nhất (`C` — hỏi xác nhận nếu `confirmCtrlC` bật, `O`, `U`, `L`, `D`, `Z`, `R`, `A`, `E`) kèm gợi ý `"Hoặc gõ phím bất kỳ"`.
   - Bấm 1 phím chữ trong dải này gửi ngay `ctrl-<letter>` và tự tắt `ctrlArmed`, **không hề động tới bàn phím ảo**! Nếu người dùng vẫn gõ trên bàn phím ảo, cơ chế `onBeforeInput` ở `composer.tsx:109` vẫn hoạt động song song như cũ.
3. **Bổ sung `backspace` (`⌫`) vào `KEY_IDS` (`app/phone/src/prefs.ts:83` & `key-bar.tsx:18`)**:
   - Đưa `"backspace"` (`⌫`) vào bảng phím mặc định (`esc`, `tab`, `shift-tab`, `backspace`, `enter`, `up`, `down`, `left`, `right`, `pgup`, `pgdn`, `ctrl-c`), cho phép người dùng tuỳ chỉnh ẩn/hiện/sắp xếp trong Settings như các phím khác.
4. **Nâng cấp `QuickChips` phân biệt chip gửi ngay vs chip chèn tiền tố**:
   - Chip kết thúc bằng khoảng trắng hoặc là tiền tố (`@`, `/`) → chạm 1 lần chèn vào ô nhập và mở bàn phím để gõ tiếp.
   - Chip lệnh độc lập (`yes`, `no`, `continue`, `/compact`, `/clear`) → tùy chọn rõ ràng trong Settings (mặc định: **chạm 1 lần gửi ngay** khi ô nhập đang trống, kèm icon mũi tên nhỏ `▸` trên chip và giữ lâu để chỉ chèn vào ô sửa; khi ô nhập đang có sẵn chữ nháp thì chạm 1 lần chỉ chèn vào con trỏ để không gửi nhầm!). Điều này triệt tiêu hoàn toàn cảnh bấm `yes` → bàn phím nhảy lên → bấm `Gửi` → bàn phím tụt xuống.
   - Cho phép tùy chọn trong Settings giữ chế độ **"Hiện cả 2 hàng Phím + Mẫu"** cho người dùng màn hình lớn / iPad.

### 2.3. Chuyển phiên nhanh 1 tay & Điều hướng trong phiên dài
- **Quick Session Switcher Bottom Sheet (`app/phone/src/session-switcher.tsx`)**:
  - Chạm vào `.title-block` trên Header (thêm mũi tên nhỏ `▾` khi có ≥ 2 phiên đang chạy) mở bottom sheet ở tầm ngón cái liệt kê các phiên theo thứ tự ưu tiên: **Cần bạn (hổ phách)** → **Đang làm (xanh ngọc)** → **Xong / Rảnh**.
  - Nếu trong lúc đang xem phiên A (ví dụ Devin), phiên B (ví dụ Claude) chuyển sang trạng thái `waiting` (cần duyệt quyền / hỏi câu mới), hiện 1 thanh pill nổi nhỏ ở góc trên-phải terminal: **`! Claude đang chờ bạn →`** — chạm 1 lần nhảy thẳng sang Claude!
- **Floating Jump Pill trong `TerminalText` (`terminal-text.tsx`)**:
  - Khi người dùng cuộn lên đọc phần output cũ (`!atEnd`), hiện cụm nút nổi gọn ở góc dưới-phải khung terminal (tương đương `.scroll-pill` trên Desktop): **`↑ Lượt trước`** (nhảy tới khối `.term-block.user` phía trên) và **`↓ Cuối trang`** (nhảy về cuối và khôi phục auto-follow).

---

## 3. File ảnh hưởng

- `app/phone/src/app.tsx`: nút Remote Screen/Takeover trên Header, chấm trạng thái trên subtitle, trigger `SessionSwitcher`.
- `app/phone/src/session-view.tsx`: bỏ `.takeover-entry` chiếm 56px, tích hợp `AdaptiveActionBar`, thanh báo phiên khác đang chờ.
- `app/phone/src/key-bar.tsx` + `prefs.ts`: thêm `backspace`, dải Ctrl Quick-Chord, Dynamic Context Pills (`esc2`, `ctrl-o`, `shift-tab`), chế độ deck gọn 1 hàng.
- `app/phone/src/quick-chips.tsx` + `composer.tsx`: logic chạm gửi ngay khi ô trống / chèn khi có nháp hoặc tiền tố `@`.
- `app/phone/src/terminal-text.tsx`: nút nổi `↑ Lượt trước` / `↓ Cuối trang`.
- `app/phone/src/session-switcher.tsx` (file mới): bottom sheet chuyển phiên nhanh.
- `app/phone/src/phone.css`, `app/src/locales/vi/phone.json`.

---

## 4. Kiểm thử & Nghiệm thu Phase 3

- **Unit tests (Vitest):**
  - `prefs.test.ts`: tương thích ngược `readKeyBar` khi thêm `"backspace"` vào `KEY_IDS` (cấu hình cũ tự thêm `backspace` mà không làm hỏng thứ tự đã lưu).
  - `key-bar.test.ts`: gửi `esc2` phát 2 lệnh `esc` cách nhau `120ms`; bấm `Ctrl` rồi bấm `O` trong Quick-Chord gửi `ctrl-o` và nhả `ctrlArmed`; `Ctrl` + `C` vẫn đi qua hộp xác nhận `confirmCtrlC`.
  - `quick-chips.test.ts`: chạm `yes` lúc ô trống gửi thẳng; chạm `yes` lúc ô đang có chữ nháp chỉ chèn vào con trỏ; chạm `@` luôn chèn và mở bàn phím.
- **E2E (`scripts/e2e/phone_tour.py` & `scripts/e2e/mobile.py`):**
  - Đo chiều cao thực của `<pre class="screen">` / `.term-smart` trên viewport `390×844` trước và sau Phase 3 → khẳng định tăng tối thiểu **+100px** (chưa mở bàn phím).
  - Kiểm tra mọi nút trên Header, Adaptive Action Bar, Ctrl Quick-Chord, và Session Switcher đạt chuẩn `≥ 44×44px` (`0 small`).
  - Xác nhận tất cả selector E2E cũ (`[data-see-screen]`, `[data-take-over]`, `[data-key]`, `[data-chip]`, `[data-ctrl-c-confirm]`) được giữ nguyên hoặc cập nhật đồng bộ trong test.
