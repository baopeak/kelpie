# Chức năng trên điện thoại: các công cụ khác có gì, Kelpie còn thiếu gì (25/12/2026)

Mức chứng cứ: **[V]** đã qua ba lượt kiểm chứng trong quy trình nghiên cứu; **[N]** đọc từ trang nguồn, chưa kiểm chéo. Cột Kelpie đối chiếu trực tiếp với mã trong `app/phone/src`.
Không có sản phẩm nào được chạy thử: tất cả là tài liệu và ghi chú phát hành của nhà cung cấp.

| Chức năng | Ai có | Kelpie trước đợt này | Sau đợt này |
| --- | --- | --- | --- |
| Bấm đường dẫn trong terminal để mở tệp | Orca 0.0.60 [V], Oppi [N] | Không | Có, cả `path:dòng`, đường dẫn cụt đầu, nhiều tệp trùng đuôi |
| Cây thư mục, tìm tệp | Orca [V]; Happier, HAPI, Moshi, Oppi [N] | Không | Có, cả thư mục ngoài dự án |
| Xem mã, Markdown, ảnh, PDF, video, âm thanh | Orca [V] | Không | Có |
| Danh sách tệp thay đổi và diff | Orca, Codex [V]; Claude Code Remote Control, Moshi [N] | Không | Có |
| Nhận xét theo dòng rồi gửi agent | Orca [V]; Codex, Happier, Oppi [N] | Không | Có |
| Gõ `@` để chọn tệp | Claude Code Remote Control [N] | Không | Có |
| Trích một đoạn hội thoại vào tin nhắn | Orca [V] | Không | Có |
| Gửi tệp bất kỳ, không chỉ ảnh | Claude Code Remote Control, Codex, HAPI [N] | Chỉ ảnh | Có, tối đa 25 MB |
| Stage, commit, push, pull, đổi nhánh | Orca [V]; Happier [N] | Không | Có |
| Sửa, tạo, đổi tên, xoá tệp, tải tệp vào thư mục | Orca [V] | Không | Có |
| Lựa chọn "luôn cho phép" | chưa khảo sát | Chỉ trên máy tính | Có |
| Đổi tên, dừng, chạy lại, đóng phiên | Moshi, Copilot CLI, Claude Code Remote Control [N] | Không | Có |
| Quay lại các tệp trước một lượt của agent | Replit (checkpoint) [N] | Chỉ trên máy tính | Có |
| Danh sách lệnh `/` khi gõ | Orca, Happy [N] | Chỉ có mẫu soạn sẵn | Có |
| Mức sử dụng | Orca [V], Moshi [N] | Không | Có: token, chi phí, hạn mức còn lại của từng tài khoản và đổi tài khoản (cần cửa sổ Kelpie đang mở) |
| Chạy, bật, tắt tự động hóa | Orca (sửa automation) [N] | Không | Có, trừ tạo mới và sửa |
| Tìm phiên | Moshi [N] | Không | Có |
| Xem và dừng tiến trình phiên đã chạy | Moshi (liệt kê shell nền) [N] | Không | Có |
| Đổi model, effort, chế độ quyền trong chat | Happy, Claude Code Remote Control [N] | Không | Có, với Claude Code, Codex và các agent ACP |
| Tạo worktree mới | Orca, Moshi, Omnara [N] | Không | Có, khi bắt đầu phiên |
| Merge PR, thông báo, giờ yên lặng, đọc chính tả, hộp *Cần bạn* | nhiều sản phẩm | Có | Có |
| Xem trang web chạy trên máy (localhost) | Moshi, Termius [N] | Một phần: điều khiển khung trình duyệt, xem màn hình | Có, mở thẳng trong trình duyệt của điện thoại (Tailscale hoặc cùng mạng, không qua relay) |
| Tệp và Git của phiên SSH | chưa khảo sát | Không | Có |
| Hộp thư chờ gửi khi mất kết nối | Orca [V] | Không | Có; tin nhắn được giữ lại nếu phiên đã đổi trạng thái |
| Tiếp tục chat đã dừng, rẽ nhánh hội thoại | Orca [V]; Codex, Claude Code [N] | Không | Có (cần cửa sổ Kelpie đang mở) |
| Nhận tệp từ bảng Chia sẻ của Android | HAPI [N] | Không | Có; iOS không hỗ trợ |

## Chưa làm

| Chức năng | Ai có | Lý do |
| --- | --- | --- |
| Live Activities trên màn hình khoá iPhone | Grok Build [V], GitHub Mobile, Moshi, Oppi [N] | Chỉ ứng dụng native làm được. |
| Quay lại một tin nhắn cũ trong hội thoại | Orca [V] | Cần lệnh riêng cho từng agent; hiện có hoàn tác tệp theo lượt và rẽ nhánh. |

## Khảo sát bổ sung (25/12/2026, buổi tối)
JetBrains Air (theo dõi, trả lời, bắt đầu phiên), Warp (liên kết điều khiển qua web), Paradev (tên mới của Superset: terminal và diff), Conductor (iOS, cloud và thử nghiệm với máy Mac), Replit, Happy, Omnara, Copilot CLI, Antigravity và Termius. Zed chưa có bản điện thoại, còn Vibe Kanban đã ngừng phát triển thương mại.
Omnara chỉ đọc được qua kết quả tìm kiếm (trang App Store báo 404); Reddit và Product Hunt chặn truy cập tự động nên chưa có ý kiến trực tiếp của người dùng.

## Nguồn chính
- Orca: https://www.onorca.dev/docs/mobile, https://apps.apple.com/us/app/orca-ide/id6766130217, https://orca.dev/changelog/1-4-314
- Codex: https://learn.chatgpt.com/docs/remote-connections, https://developers.openai.com/blog/mastering-codex-remote-for-engineering
- Grok Build (trước là ứng dụng Cursor): https://cursor.com/docs/cloud-agent/mobile
- GitHub Mobile: https://github.blog/changelog/2026-07-08-github-mobile-live-notifications-for-copilot-cli-sessions/
- Happier (MIT): https://raw.githubusercontent.com/happier-dev/happier/dev/README.md
- Oppi: https://raw.githubusercontent.com/duh17/oppi/HEAD/CHANGELOG.md

HAPI theo giấy phép AGPL-3.0 nên chỉ dùng để tham khảo. Không có mã của dự án nào được chép vào Kelpie.
- Bổ sung: https://www.jetbrains.com/help/air/air-on-mobile-remote-control.html, https://code.claude.com/docs/en/remote-control, https://happy.engineering/docs/features/, https://paradev.com/compare/superset-vs-conductor, https://termius.com/blog/8-tips-for-using-ai-agents-on-mobile-in-termius, https://docs.warp.dev/agent-platform/cli-agents/remote-control/
