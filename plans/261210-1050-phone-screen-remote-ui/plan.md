# Phone remote screen: compact bar, shortcuts, reliable taps, brighter edge button

Branch `fix/screen-remote-ui` (worktree `D:\Works\Kelpie-worktrees\screen-remote-ui`, from origin/master 0.1.45).
Second opinion: `plans/reports/agy-carbon-screen-ui.md` (agy, Gemini 4 Carbon High) - agrees with the causes below.

## 50 use cases khi remote từ iPhone (✅ có, ⚠️ có nhưng khó dùng, ❌ chưa có, P1 = sửa trong đợt này)

Gõ và chỉnh sửa
1. Gõ một câu vào ô chat/Word/IDE ✅
2. Gõ tiếng Việt có dấu (Telex/VNI) ✅
3. Enter để gửi/xuống dòng ⚠️ (phím ⏎ bị cuộn khuất) P1
4. Xóa ký tự Backspace ⚠️ P1
5. Delete ký tự sau con trỏ ⚠️ P1
6. Chọn hết Ctrl+A ⚠️ (phải bật Ctrl rồi gõ chữ) P1
7. Copy Ctrl+C ⚠️ P1
8. Paste Ctrl+V (clipboard máy tính) ⚠️ P1
9. Cut Ctrl+X ⚠️ P1
10. Undo Ctrl+Z / Redo Ctrl+Y ⚠️ P1
11. Lưu Ctrl+S ⚠️ P1
12. Tìm Ctrl+F ⚠️ P1
13. Di chuyển con trỏ bằng mũi tên ⚠️ P1
14. Bôi đen bằng Shift+mũi tên (giữ Shift nhiều lần) ❌ P1 (khóa modifier bằng chạm đôi)
15. Ctrl+chữ khi ô nhập đang có nháp ❌ (bị gõ thành chữ) P1
16. Dán chữ từ điện thoại sang máy tính ✅ (Paste from phone → gõ)
17. Nhập mật khẩu không hiện chữ ✅ (Hide)
18. Câu soạn sẵn (quick texts) ✅
19. Đọc chính tả bằng mic ✅
20. Gọi lại chữ đã gõ trước ✅
21. Ctrl+C ngắt lệnh trong terminal ⚠️ P1
22. Tab chuyển ô / tự hoàn thành ⚠️ P1
23. Esc đóng hộp thoại ⚠️ P1

Chuột và điều hướng
24. Click / double click ✅
25. Chuột phải ✅
26. Kéo thả ✅
27. Cuộn trang ✅ (khi phóng to thì ⚠️, Phase 2)
28. Phóng to đọc chữ nhỏ, Fit lại ✅
29. Chế độ trackpad / chạm trực tiếp ✅
30. Nút chuột nổi (trái/giữa/phải/cuộn/giữ) ✅ (ẩn trong menu)
31. Làm nét chữ khi mạng chậm ✅

Cửa sổ và hệ thống
32. Chuyển cửa sổ Alt+Tab ⚠️ P1
33. Về desktop Win+D ❌ P1
34. Chụp vùng màn hình Win+Shift+S ❌ P1
35. Task Manager Ctrl+Shift+Esc ❌ P1
36. Mở/đóng tab trình duyệt Ctrl+T / Ctrl+W ❌ P1
37. Tải lại F5 ⚠️ P1
38. Phím Win (Start) ⚠️ P1
39. Máy Mac: ⌘C/⌘V/⌘Tab/⌘Space ⚠️ P1
40. Chọn màn hình / cửa sổ để xem ✅ (chỉ lúc bắt đầu)
41. Đổi màn hình khi đang xem ❌ Phase 2
42. Xoay ngang điện thoại ✅

Khung giao diện
43. Mở remote là thấy ngay thanh chức năng ❌ P1
44. Bấm nút khi bàn phím đang bật/tắt không bị trượt ❌ P1
45. Nút menu sát mép, dễ thấy ✅ (sai vị trí cũ, mờ) P1
46. Thu thanh để xem toàn màn hình ✅ (nút X), nhớ lựa chọn P1
47. Dừng phiên / kết nối lại ✅

Chưa có, cần thêm giao thức (Phase 2, cần anh duyệt)
48. Lấy clipboard máy tính về điện thoại ❌
49. Đặt clipboard máy tính từ điện thoại (dán nguyên khối vào IDE) ❌
50. Gửi file/ảnh từ điện thoại lên máy tính ❌
51. Tải file từ máy tính về điện thoại ❌
52. Cuộn tốt khi đang phóng to ⚠️

## Root causes (verified in code)

- Bar hidden on open: `keys` starts `false` (`screen-view.tsx` Live), and opening it always focuses the field (soft keyboard).
- Enter/Delete not visible: the keys deck starts with Ctrl Shift Alt Win, which fill the ~220 px left after the deck tabs; no one-tap combos exist.
- Dead taps when the keyboard moves: (1) mod/key buttons lack `onPointerDown` preventDefault, so a tap blurs the field, `fit()` runs on blur
  (`document.activeElement === textField`), `.screen-live` jumps ~340 px before `click`, and the click misses; same for X. (2) iOS leaves
  `window.scrollY` set after the keyboard closes; `fit()` never resets it, so fixed-layer hit tests are offset. (3) `[data-screen-acc-menu]`
  is inserted at the start of `.screen-deck` when `keyboard()` flips, shifting tabs and keys 38 px mid-tap. (4) `orientationOf(area)` reads
  portrait-with-keyboard as landscape.
- Button 60 px off the edge: positions kept before `fabSnap` existed (#196) are never re-snapped; margin 8 and faded scale add more.
  Dim: light theme `--accent #b4501f` at opacity .6 over black.

## Phase 1 changes (phone client only, no wire change; helper already takes letters/digits with mods on Windows and Mac)

See the sidekick brief in the session; acceptance = vitest + typecheck + i18n + build:phone + `scripts/e2e/screen_phone.py` new checks.
