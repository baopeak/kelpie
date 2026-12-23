# Tự chuyển tài khoản khi chạm giới hạn và làm tiếp

Ngày: 2026-12-23. Tiếp nối `plans/261220-1439-multi-account-sync-and-cockpit/plan.md`.

## Quyết định
- Khởi động lại CLI chính chủ rồi resume; không làm proxy. Anthropic cấm bên thứ ba lưu hoặc làm trung gian token Claude.ai
  (code.claude.com/docs/en/legal-and-compliance); Google cấm dùng token OAuth ngoài runtime chính thức (antigravity.google/terms).
- Điều khoản đã đọc của bốn hãng không nêu đích danh việc một người xoay các tài khoản của mình: "chưa rõ", không phải
  "được phép". Vì vậy công tắc mặc định tắt và hỏi xác nhận khi bật.

## Đã làm
- [x] `session.set_env_restart` nhận `continue: true`: tin nhắn đi cùng lệnh resume, bị bỏ nếu không chắc đúng hội thoại.
- [x] Chat: gửi `continue` qua hàng đợi của chat mới, kể cả ở tab nền.
- [x] Chọn tài khoản còn nhiều nhất hoặc theo thứ tự danh sách; loại từng tài khoản; nút "Chuyển lại".
- [x] Tài khoản đã cạn không được dùng lại trước giờ reset; mọi tài khoản đều cạn thì chờ tài khoản hồi sớm nhất.

## Chưa làm
- [ ] Thử với một lần chạm giới hạn thật, và qua cửa sổ app thật.
- [ ] Hẹn giờ "tài khoản hồi sớm nhất" nằm ở cửa sổ, chưa chạy khi cửa sổ đóng.
