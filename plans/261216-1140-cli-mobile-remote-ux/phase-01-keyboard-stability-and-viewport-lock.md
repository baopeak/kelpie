# Phase 1: Khóa ổn định bàn phím ảo & đồng bộ Visual Viewport

**Ưu tiên:** P0 (sửa dứt điểm lỗi khó chịu nhất người dùng báo: *"khi bấm giữa bàn phím và giao diện remote, bàn phím bị nhảy lên xuống rất khó điều khiển"*).
**Tầng ảnh hưởng:** Phone client (`app/phone/src/`). Không thay đổi wire/daemon.
**Ước lượng:** 2 ngày.

---

## 1. Bối cảnh & 6 nguyên nhân gốc đã xác minh

Chi tiết trích dẫn từng dòng mã trong [báo cáo phân tích](../reports/ui-analysis-261216-cli-mobile-remote.md#2-chẩn-đoán-gốc-rễ-lỗi-khi-bấm-giữa-bàn-phím-và-giao-diện-remote-bàn-phím-bị-nhảy-lên-xuống-rất-khó-điều-khiển):

1. `screen-view.tsx:580, 857`: `down()` trên `.screen-canvas` không gọi `e.preventDefault()`, `holdPageStill` (`screen-page-guard.ts:25`) không chặn 1-finger `touchstart` → chạm màn hình remote làm `blur` `textField` → bàn phím sập -336px; chạm lại phím ký tự/ô nhập → bật +336px.
2. `screen-page-guard.ts:46-71`: `keyboardRoom` chỉ so `vv.height < clientHeight - 80` → trên Android Chrome khi layout co theo bàn phím (`clientHeight` giảm bằng `vv.height`), trạng thái `keyboard()` bị lật `true → false` ngay khi bàn phím đang mở; trên iOS `win.scrollTo(0, 0)` chạy sớm giữa animation đóng.
3. `screen-view.tsx:957, 978, 981, 984, 996`: Chạm khe 4–6px giữa các nút hoặc chạm nút `disabled` trong `.screen-keys` không rơi vào `target.closest("button")` → làm `blur` bàn phím; ngược lại bấm `CHAR_KEYS`/`QuickChips`/`Hide` khi bàn phím đang đóng lại gọi cứng `keepTyping()` ép bàn phím bật tung lên.
4. `pane-takeover.tsx:101-112`: Chưa có `onPointerDown` giữ focus và chưa có `watchKeyboard`.
5. `key-bar.tsx:67, 73` + `composer.tsx:131, 163, 294, 404`: `KeyBar` dùng `onMouseDown` (kém tin cậy trên cảm ứng), nút `Gửi` và `Stop` không giữ focus, `QuickChips` chèn xong gọi `box.focus()` không `{ preventScroll: true }`.
6. `phone.css:82-84, 145`: `SessionView` không gắn `visualViewport`, khiến iOS Safari trượt trôi cả `header#top` và phần trên terminal ra khỏi màn hình mỗi khi gõ.

---

## 2. Thiết kế trạng thái bàn phím rõ ràng (2 chế độ tách biệt)

```text
[Chế độ 1: Chỉ mở thanh phím tắt]         [Chế độ 2: Đang gõ — Bàn phím ảo được GHIM]
┌──────────────────────────────┐          ┌──────────────────────────────┐
│  Khung Remote / Terminal     │          │  Khung Remote / Terminal     │
│  (85–88% chiều cao màn hình) │          │  (vừa khít trên bàn phím)    │
│                              │  chạm    │  * Chạm/kéo/click trên PC    │
│  * Bấm Ctrl+C, Enter, Tab... │  ô nhập  │    KHÔNG làm tụt bàn phím! * │
│    KHÔNG làm bật bàn phím ảo │ ───────► │                              │
├──────────────────────────────┤          ├──────────────────────────────┤
│ [Phím tắt] [Enter][⌫][Tab]…  │ ◄─────── │ [Phím tắt] [Enter][⌫][Tab]…  │
│ [Gõ chữ lên máy tính...] [➤] │  bấm ⌨↓  │ [Gõ chữ...] [☰] [➤] [⌨↓]    │
└──────────────────────────────┘          ├──────────────────────────────┤
                                          │    Bàn phím ảo iOS/Android   │
                                          │       (đứng yên ổn định)     │
                                          └──────────────────────────────┘
```

---

## 3. Thay đổi chi tiết theo từng file

### 3.1. `app/phone/src/screen-page-guard.ts` (Viết lại chuẩn đa nền tảng iOS + Android)
- Tách kiểu trả về của `watchKeyboard` thành `KeyboardViewportState`:
  ```ts
  export interface KeyboardViewportState {
    /** Bàn phím ảo thực sự đang mở (dùng cho nút UI: hiện nút ⌨↓, ẩn FAB, thu gọn padding). */
    open: boolean;
    /** Khung tọa độ visualViewport cần áp vào container fixed/root (chỉ set khi visualViewport lệch layout viewport, ví dụ iOS Safari; null khi OS đã tự co layout viewport như Android). */
    box: { top: number; height: number } | null;
  }
  ```
- Thuật toán phát hiện chống rung (hysteresis + baseline):
  - Duy trì `baselineHeight` theo từng hướng xoay (`portrait` / `landscape`), chỉ cập nhật tăng hoặc cập nhật khi `!isTextField(doc.activeElement)` và không đang pinch zoom (`vv.scale <= 1.01`).
  - `open` chuyển từ `false → true` khi `vv.height <= baselineHeight - 110` (hoặc `doc.documentElement.clientHeight <= baselineHeight - 110` khi đang focus ô nhập trên Android).
  - `open` chuyển từ `true → false` chỉ khi `vv.height >= baselineHeight - 60` (tránh dao động ở ngưỡng 80px).
  - `box` = `{ top: Math.max(0, vv.offsetTop), height: vv.height }` khi `vv.scale <= 1.01 && (vv.height < doc.documentElement.clientHeight - 2 || vv.offsetTop > 1)`; ngược lại `null`.
  - **Không** gọi `win.scrollTo(0, 0)` ngay giữa animation đang trượt đóng: chỉ reset `scrollTo(0, 0)` sau khi `open === false` ổn định qua 1 `requestAnimationFrame` (hoặc `setTimeout(..., 60)` sau `vv.resize` cuối cùng) và `!isTextField(doc.activeElement)`.
- Trong `holdPageStill`:
  - Thêm tham số tùy chọn `keepFocus?: () => boolean`.
  - Trên `box` (`touchstart`, `{ passive: false }`): nếu `touches.length > 1` → luôn `cancel(e)`; nếu `touches.length === 1 && keepFocus?.()` → `cancel(e)` để iOS WebKit không rút focus khỏi `textField` khi chạm 1 ngón vào màn hình remote! (Kiểm chứng: `PointerEvent` `pointerdown/move/up` vẫn nhận đầy đủ trên iOS Safari và Android Chrome khi `touchstart` gọi `preventDefault()`, nhưng browser ngừng tạo synthetic `mousedown`/focus shift!).

### 3.2. `app/phone/src/screen-view.tsx`
- **Ghim bàn phím khi chạm khung hình remote**:
  - Truyền `keepFocus: () => document.activeElement === textField` vào `holdPageStill`.
  - Trong `down(e: PointerEvent)` trên `.screen-canvas`: nếu `document.activeElement === textField`, gọi `e.preventDefault()`.
  - Kết quả: Khi bàn phím đang mở, người dùng chạm trackpad / click ô input mới trên máy tính / rê chuột / double-click / long-press → **bàn phím ảo đứng yên tuyệt đối**.
- **Chặn blur trên toàn bộ thanh `.composer.screen-keys` (kể cả khe hở & nút `disabled`)**:
  - Thay điều kiện cũ tại dòng 957 (`target !== textField && target.closest("button")`) bằng:
    ```tsx
    onPointerDown={(e) => {
      const target = e.target as Element;
      if (!target.closest("textarea, input, select")) e.preventDefault();
    }}
    ```
- **Không tự ý bật bàn phím khi bàn phím đang đóng**:
  - Hàm `keepTyping()` đổi thành `keepTypingIfOpen()`: chỉ gọi `textField.focus({ preventScroll: true })` nếu `wasFocused` là `true` trước cú chạm.
  - Chỉ `openKeys()` (từ menu / 3 ngón tay) hoặc cú chạm trực tiếp vào `<textarea data-screen-text>` mới chủ động gọi `textField.focus({ preventScroll: true })`.
- **Tách rõ nút `⌨↓` (Ẩn bàn phím ảo) và nút `✕` (Thu gọn thanh công cụ)**:
  - Khi `keyboard().open` là `true`: nút cuối dòng `.takeover-text` hiển thị biểu tượng **`⌨↓` (`aria-label="Ẩn bàn phím"`)** — bấm vào chỉ `textField.blur()` để hạ bàn phím ảo xuống, **giữ nguyên thanh phím tắt 1 dòng ở đáy**.
  - Khi `keyboard().open` là `false`: nút đó là **`✕` (`aria-label="Thu gọn thanh phím tắt"`)** — bấm vào mới đóng hẳn thanh công cụ (chế độ xem toàn màn hình).

### 3.3. `app/phone/src/pane-takeover.tsx`
- Áp dụng chung `watchKeyboard` và `holdPageStill` (với `keepFocus`) như `ScreenView`.
- Thêm `onPointerDown` chống blur trên toàn bộ `.composer` của `PaneTakeover` (đặc biệt các phím `Tab`, `⇧Tab`, `Enter`, `Esc`, `Backspace` và nút `Type it`).
- Đổi `<input type="password">` cố định thành ô văn bản có nút **`Ẩn` (`Hide`)** giống `ScreenView` để gõ được cả email/tên đăng nhập/mã OTP rõ ràng và ẩn khi gõ mật khẩu.

### 3.4. `app/phone/src/app.tsx`, `session-view.tsx`, `key-bar.tsx`, `composer.tsx`, `quick-chips.tsx`, `phone.css`
- **Đồng bộ `visualViewport` cho toàn app (`#root`) khi ở `SessionView` / `ChatView` trên iOS**:
  - Gắn 1 `watchKeyboard` duy nhất ở `app.tsx` (khi không ở `ScreenView`, vốn có `<Portal>` riêng) để cập nhật CSS variables `--vv-height` và `--vv-top` trên `#root` (chỉ khi `box !== null`, tức iOS Safari không tự co layout viewport).
  - Trong `phone.css`: khi `html.kb-vv`, `#root { position: fixed; left: 0; right: 0; top: var(--vv-top); height: var(--vv-height); }` và `header#top` giữ nguyên vị trí phía trên cùng — **Header không còn bị đẩy mất khi mở bàn phím trên iPhone**, đồng thời `TerminalText` và `ChatView` lắng nghe resize để giữ dính đáy (`atEnd`) mượt mà.
- **Sửa lỗi nhảy bàn phím trong `KeyBar`, `Composer`, `ChatComposer`, `QuickChips`**:
  - `key-bar.tsx`: đổi `onMouseDown={(e) => e.preventDefault()}` sang `onPointerDown={(e) => e.preventDefault()}` trên mọi phím `.key` và thêm `onPointerDown` ở container `.composer` (chặn blur trên khe hở, nút `Gửi`, nút `Stop`, nút `Mic`, nút xác nhận).
  - `composer.tsx`: nút `Gửi` giữ bàn phím đang mở (nếu đang mở) nhờ `onPointerDown` trên `.composer`, KHÔNG tự làm tụt bàn phím sau mỗi lần gửi; thêm nút ẩn bàn phím nhanh nếu cần.
  - `quick-chips.tsx` + `composer.tsx` (`putChip`):
    - Khi bàn phím đang đóng: bấm 1 chạm vào chip hoàn chỉnh (`yes`, `no`, `continue`, `/clear`, `/compact`) không gọi `box.focus()` ép bật bàn phím nữa (chi tiết chế độ gửi nhanh ở Phase 3; ở Phase 1 tối thiểu bỏ việc tự bật bàn phím khi không phải chip tiền tố và luôn dùng `box.focus({ preventScroll: true })` mỗi khi focus).
  - Thêm `touch-action: pan-x` tường minh cho `.keys`, `.keybar`, `.shortcutbar`, `.quick-chips` để vuốt ngang chọn phím vẫn mượt tuyệt đối dù có `pointerdown.preventDefault()`.

---

## 4. Kiểm thử & Nghiệm thu Phase 1

- **Unit tests (Vitest — `app/phone/src/screen-page-guard.test.ts` mở rộng):**
  - Mô phỏng iOS Safari: `clientHeight = 844`, `vv.height` giảm `844 → 508` với `offsetTop = 60` → `open: true`, `box: { top: 60, height: 508 }`; khi trượt đóng `508 → 790` (vẫn dưới `baseline - 60`) chưa reset `scrollTo(0, 0)`; về `844` và hết focus → mới `scrollTo(0, 0)` sau 1 frame.
  - Mô phỏng Android Chrome: `clientHeight` và `vv.height` cùng co `850 → 520` → `open` vẫn **`true`** (không bị lật về `false`!), `box` = `null` (tránh co 2 lần).
  - Mô phỏng xoay ngang (`orientationchange`): `baselineHeight` tự tính lại đúng, không kẹt trạng thái `open`.
  - Kiểm tra `holdPageStill`: 1-finger `touchstart` gọi `preventDefault()` khi `keepFocus() === true`, và không chặn khi `keepFocus() === false`.
- **E2E (`scripts/e2e/screen_phone.py` + `scripts/e2e/mobile.py`, daemon cô lập):**
  - Trong `ScreenView`: focus `textField` → dispatch pointerdown/up trên `.screen-canvas`, trên khe hở `.screen-acc`, trên nút `disabled` `.screen-type` → khẳng định `document.activeElement === textField` giữ nguyên 100%, không phát sinh `blur`.
  - Bấm nút `⌨↓` → `textField` mới `blur`, thanh `.screen-keys` vẫn mở (`data-screen-keys="open"`).
  - Trong `SessionView`: focus `Composer` → bấm phím `KeyBar`, bấm `Gửi`, bấm khe hở → `document.activeElement` giữ nguyên; khi `Composer` chưa focus → bấm `CHAR_KEYS` không ép bật focus.
- **Kiểm tra thực tế trên iPhone (Safari + Home Screen PWA) & Android Chrome:**
  - Kịch bản 10 lần chạm xen kẽ Remote Screen ↔ gõ phím ↔ Send ↔ click ô mới trên PC → bàn phím đứng yên 0 lần nhảy.
  - Kịch bản mở `SessionView` trên iPhone, mở bàn phím gõ tiếng Việt (Telex) → Header `#top` vẫn hiển thị đầy đủ phía trên, không bị đẩy trôi khỏi viewport.
