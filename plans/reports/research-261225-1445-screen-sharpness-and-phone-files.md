# Hình điều khiển từ xa bị mờ và việc mở tệp trên điện thoại (25/12/2026)

Mức chứng cứ: **[Đ]** đo hoặc chạy trên máy này; **[V]** đã qua ba lượt kiểm chứng trong quy trình nghiên cứu; **[N]** đọc từ trang nguồn, chưa kiểm chéo; **[S]** suy luận.

## Nguyên nhân hình mờ [Đ]
- `kelpied.log`, phiên 09:51–09:53: bitrate xuống từ 500 còn 150 kbps trong 38 giây, trong khi độ trễ nền là 13–29 ms và 5 trong 9 lần cắt có `inflight=0`.
- Ở 150 kbps, theo thang trong `control.rs`, màn hình 1080p chỉ còn khoảng 356 dòng ở 5 fps, và crisp tiles tắt (cần từ 1 Mbps và 10 giây không bị cắt).
- Bản sửa bộ điều khiển (`proven`, `fills_the_link`, `new_way`, trần 8 Mbps) nằm trong thay đổi chưa commit, chưa có trong bản đang cài, chưa thử trên iPhone.

## Nút Làm nét (Sharpen) [Đ]
- Nó chờ top-off của video kết thúc. Top-off chỉ chạy khi không có khung mới, nên một spinner quay liên tục giữ nó mãi.
- Nó còn chờ tích đủ 32 KB, tức khoảng 2,5 giây ở 150 kbps.
- Đã sửa: gửi ngay các ô đứng yên, 32 KB đầu đi liền, cỡ mảnh theo ngân sách còn lại. Hai test tái hiện đã lỗi trước khi sửa và đạt sau khi sửa.
- Còn lại: crisp tiles tự động vẫn chờ top-off, nên có thể bị giữ theo cùng cách khi màn hình luôn có chuyển động.

## Codec và cách gửi: phép đo [Đ]
Trang mã nền tối 1080p, mỗi 3 khung cuộn một dòng, 3 giây, Media Foundation trên GTX 1050 Ti, CBR, bộ đệm hai khung. SSIM kênh sáng (dB) của vùng 640×720 mà điện thoại nhìn thấy khi zoom:

| kbps đặt | H.264 cả màn hình | HEVC cả màn hình | H.264 chỉ vùng xem | HEVC chỉ vùng xem |
| --- | --- | --- | --- | --- |
| 1000 | 12,8 | 15,9 | 17,8 | 21,6 |
| 2000 | 18,4 | 23,1 | 24,4 | 27,6 |
| 4000 | 23,9 | 28,7 | 32,7 | 33,4 |
| 8000 | 29,6 | 31,9 | 39,4 | 37,4 |

Bậc 33% hiện nay chỉ đạt 3,8–4,4 dB, kể cả ở 600 kbps: giới hạn là độ phân giải, không phải codec. Vùng xem ở độ phân giải gốc đạt 10,1 dB khi đặt 300 kbps (thực tế 435).

AV1 phần mềm (SVT, chế độ nội dung màn hình), vùng xem: 29,1 dB ở 1338 kbps thực tế, cao hơn HEVC 27,6 dB ở 1636 kbps.

Giới hạn: một GPU, một nội dung, một lần chạy; bộ mã hoá không bám đúng bitrate đặt (H.264 cả màn hình ở mức 1000 thực tế là 1448), nên bảng chỉ cho biết hướng và cỡ chênh lệch. Phép so x265 4:2:0 với 4:4:4 không dùng được để xếp hạng vì bitrate thực thấp hơn nhiều mức đặt. Chưa đo giải mã trên iPhone.

## Công nghệ mới, xét cho Kelpie
| Công nghệ | Kết luận | Căn cứ |
| --- | --- | --- |
| Chỉ mã hoá vùng đang xem | Nên làm đầu tiên sau bản sửa bitrate | [Đ]; không tìm thấy sản phẩm nào mô tả cách này [S] |
| HEVC, H.264 dự phòng | Nên làm, dò từng máy | [Đ]; từng có lỗi `isConfigSupported` báo được nhưng giải mã hỏng ([WebKit 262950](https://bugs.webkit.org/show_bug.cgi?id=262950)) [N] |
| AV1 với palette, intra block copy | Hợp với chữ nhất, chưa làm mặc định | [Meta 06/2026](https://engineering.fb.com/2026/06/22/video-engineering/adopting-av1-for-real-time-communication-rtc-meta/) [N]; [Safari/iOS chỉ hỗ trợ hạn chế](https://webcodecsfundamentals.org/datasets/codec-support/) [V]; máy này không có mã hoá AV1 phần cứng |
| 4:4:4, AVC444 hai luồng | Chỉ chữa viền màu | [MS-RDPEGFX](https://learn.microsoft.com/en-us/openspecs/windows_protocols/ms-rdpegfx/844018a5-d717-4bc9-bddb-8b4d6be5dd3f) [V] |
| Dò băng thông kiểu GCC | Nên học: dò 3× và 6× mức đầu, dò lại mỗi 5 giây khi gửi ít | [str0m BWE](https://docs.rs/crate/str0m/0.20.0/source/docs/BWE.md), [webrtcHacks](https://webrtchacks.com/probing-webrtc-bandwidth-probing-why-and-how-in-gcc/) [N] |
| WebTransport | Có từ [Safari 26.4](https://webkit.org/blog/17862/webkit-features-for-safari-26-4/) [N]; không chữa được lỗi này, vì hiện đã có WebRTC trực tiếp | [S] |
| PyroWave | Không hợp: khoảng 200 Mbit/s, cho mạng LAN có dây | [repo](https://github.com/Themaister/pyrowave) [N] |
| Màn hình ảo theo client (Apollo) | Không hợp để xem màn hình đang dùng | [Apollo](https://github.com/ClassicOldSong/Apollo) [V] |
| Phóng nét phía client (`mwsr`, MIT) | Làm sau cùng, không khôi phục được nét đã mất | [moonlight-web](https://github.com/linckosz/moonlight-web) [V] về giấy phép |

**"Mooncast"**: không tìm thấy dự án nào tên này. Gần nhất là Moonlight, và Moonlight-Web có kiến trúc giống Kelpie nhất (GPL-3.0, chỉ tham khảo).

## Tìm và mở tệp trên điện thoại
Kelpie trên điện thoại chưa có lệnh liệt kê, tìm hay đọc tệp [Đ].

- **Orca** [N]: chạm vào chữ thì xét liên kết hoặc đường dẫn trước; mở được tệp, Markdown, HTML, ảnh, media, diff; cây thư mục có dấu git, tệp bị bỏ qua và symlink ([tài liệu](https://www.greptile.com/grepository/stablyai/orca/docs/mobile-sessions-and-terminal), [bản phát hành](https://newreleases.io/project/github/stablyai/orca/release/android-v0.0.68)).
- **Video** [N]: Safari cần trả lời Range bằng 206 kèm `Content-Range`, kể cả khi service worker trả ([bài viết 2018](https://dev.to/philnash/service-workers-beware-safaris-range-request-38i7)). ManagedMediaSource có trên iPhone từ Safari 17.1 ([WebKit](https://webkit.org/blog/14735/)).
- **PDF** [N]: pdf.js từ 4.2.67 trở lên, vì bản cũ cho PDF độc chạy JavaScript ([CVE-2024-4367](https://github.com/advisories/GHSA-wgrm-67xf-hhpq)).
- **Symlink** [N]: chỉ so đường dẫn bằng chữ là không đủ; [OpenClaw](https://advisories.gitlab.com/npm/openclaw/GHSA-fgvx-58p6-gjwc/) và [OpenCode](https://dev.to/pachilo/reading-outside-the-lines-symlink-escape-in-opencodes-file-api-5f81) đều bị thoát ra ngoài. `file_stream.rs` cũng ghi rõ là không chặn symlink, nên phần đọc cho điện thoại phải phân giải đường dẫn thật rồi mới kiểm tra.
- **CSP** [Đ]: trang do máy tính phục vụ không cho `blob:` với ảnh và media.

### Thứ tự đề xuất [S]
1. Lệnh chỉ đọc trong daemon (`fs_list`, `fs_find`, `fs_read` theo đoạn), giới hạn trong dự án, kiểm tra đường dẫn thật, chặn tệp bí mật, theo khoá ứng dụng.
2. Đường dẫn trong chat và terminal bấm được; mở bảng xem trượt từ dưới cho mã, Markdown, ảnh; đóng là về đúng chỗ cũ.
3. Thanh đường dẫn bấm được từng đoạn, cây thư mục, ô tìm tệp, danh sách tệp phiên vừa sửa.
4. PDF từng trang, rồi video qua service worker với Range.

## Chưa trả lời được
iPhone nào giải mã HEVC 4:4:4 hoặc AV1 đủ nhanh; giới hạn bộ nhớ PDF và ảnh trên iOS hiện nay; video qua service worker trên iOS mới; Media over QUIC, L4S; cách làm của Parsec, Chrome Remote Desktop, Jump Desktop, Citrix.
