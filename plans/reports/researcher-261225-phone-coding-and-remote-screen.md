# Code qua điện thoại và xem màn hình từ xa: học được gì, đã làm gì (25/12/2026)

Mức chứng cứ: **[V]** đã được kiểm chứng ba lượt trong quy trình nghiên cứu; **[M]** tôi đọc trực tiếp mã nguồn hoặc tài liệu trong repo; **[T]** chỉ trích từ trang nguồn, chưa kiểm chéo.

## Đã đưa vào Kelpie

| Việc | Học từ | Bằng chứng ở Kelpie |
| --- | --- | --- |
| Cuộn từng bước 1/4 nấc và trôi theo quán tính, chạm để dừng mà không bấm nhầm | Orca `mobile/src/browser/page-interaction/browser-touch-fling.ts` [M]; viết lại, không chép mã | vitest, `phone_remote.py` |
| Lấy clipboard của máy tính về điện thoại (`sc_copied`) | Moonlight-Web có kênh `clipboard` hai chiều [M] | test Rust, vitest, `phone_remote.py`; phần đọc clipboard thật trên Windows chưa chạy |
| Trần bitrate 4 → 8 Mbps, TURN giữ 4 Mbps | phép đo bên dưới | test đơn vị; chưa đo trên luồng thật |
| Màn hình điện thoại không tự tắt khi đang xem | Moonlight-Web dùng Wake Lock [M] | vitest; chưa thử iPhone |

### Phép đo chất lượng chữ
Trang mã 1080p30 tự tạo, cuộn 24 px mỗi khung, `h264_mf` phần cứng (GTX 1050 Ti), CBR, bộ đệm hai khung. SSIM kênh sáng khi cuộn:

| kbps | Main | High |
| --- | --- | --- |
| 2000 | 20,9 dB | 19,4 dB |
| 4000 | 23,1 dB | 23,3 dB |
| 8000 | 30,0 dB | 30,0 dB |
| 12000 | 34,9 dB | 34,7 dB |

Đổi sang H.264 High hoặc đổi `QualityVsSpeed` (20, 70) không giúp gì trên bộ mã hoá này, nên không làm. Kết quả chỉ của một GPU.

## Từng dự án
- **Codex Remote** [V]: gộp việc của nhiều máy, xem diff và kết quả test, thẻ duyệt có "Tell Codex what to do", giữ nội dung khi đang kết nối lại, Read Aloud. https://learn.chatgpt.com/docs/mobile , https://learn.chatgpt.com/docs/changelog
- **Claude Code Remote Control** [V]: push chia loại, im lặng khi người dùng đang ở máy, tệp lỗi được nói rõ trong tin. https://code.claude.com/docs/en/remote-control
- **Orca** [M]: cuộn quán tính, phím lặp, hàng tin chờ khi mất mạng (tự gửi lại), dự đoán ký tự, git và PR trên điện thoại, nhiều máy trong một app. https://github.com/stablyai/orca
- **HAPI** [V]: Queue hoặc Steer cho từng tin, Web Share Target trên Android. https://github.com/tiann/hapi
- **Codeman** [V]: lớp hiện chữ ngay khi gõ, vuốt đổi phiên, duyệt ngay trên thông báo. https://github.com/Ark0N/Codeman
- **Happy** [T]: mã hoá đầu cuối, app gốc, nhiều người cùng một phiên. https://github.com/slopus/happy
- **Moonlight-Web** [M]: cùng kiến trúc với Kelpie (data channel + WebCodecs), thêm bộ phóng nét WebGPU `mwsr` (MIT) và cảm ứng gốc 10 ngón. https://github.com/linckosz/moonlight-web
- **pixelflux/Selkies** [M]: làm nét khi hình đứng yên, tuỳ chọn 4:4:4. https://github.com/linuxserver/pixelflux
- **RustDesk 1.5** [T]: khoá zoom và kéo trên điện thoại. https://ubuntuhandbook.org/index.php/2026/09/rustdesk-1-5-0-is-out-with-screen-zoom-and-pan-lock-for-mobile/

### Orca, đọc thêm lần hai (bản 71b4457) [M]
- **Cuộn terminal** (`document/surface-input/surface-touch-gestures.ts`, `mouse-input-encoding.ts`): với chương trình vẽ toàn màn hình, vuốt được đổi thành sự kiện lăn chuột hoặc phím mũi tên gửi vào chương trình. Như vậy cả màn hình trên máy tính cũng cuộn theo. Kelpie đọc phần cũ từ tệp hội thoại của agent, không động tới máy tính, nên giữ cách của Kelpie. Với `less`, `vim`, Kelpie có phím PgUp/PgDn giữ để lặp; đổi vuốt thành lăn chuột cho riêng các chương trình này là việc có thể làm thêm.
- **Dự đoán ký tự** (`src/shared/terminal/predictive-echo/`): mặc định tắt. Chế độ tự động bật khi độ trễ từ 30 ms và tắt dưới 20 ms, chỉ đoán chữ ASCII, bỏ qua vim, tmux, ssh, sudo. Tiếng Việt có dấu không được đoán, nên lợi ích với người gõ tiếng Việt thấp.
- **Lịch sử tin đã gửi** (`terminal/history/terminal-input-history.ts`): 50 tin gần nhất, có bảng để chạm chọn lại. Kelpie có lịch sử trong ô soạn nhưng gọi bằng phím mũi tên.

## Kelpie đã có sẵn
Làm nét khi hình đứng yên (crisp tiles, top-off), không gửi khi không đổi, trackpad và chạm trực tiếp, kính lúp, push theo sự hiện diện, bàn phím soạn và gõ ngay, phím giữ để lặp, gửi ảnh, hàng đợi chat.

## Cố ý không làm
- Duyệt lệnh ngay trên thông báo: bỏ qua Face ID, trái với khoá ứng dụng.
- Tự gửi tin đã soạn lúc mất mạng: Kelpie chủ ý không gửi thứ gì sau lưng người dùng.

## Nên làm tiếp, theo thứ tự
1. Xem thay đổi (diff) và commit của phiên trên điện thoại (Codex, Orca).
2. Bộ phóng nét `mwsr` khi zoom, đo trên iPhone trước.
3. Bảng chạm để chọn lại tin đã gửi (Orca).
4. Chen lời khi agent đang chạy, nếu agent hỗ trợ (HAPI).
5. Web Share Target cho Android.
6. Dự đoán ký tự trên mạng chậm (Orca, Codeman); xếp cuối vì không giúp chữ có dấu.

## Giới hạn
Danh sách không phải là tất cả các repo. Paseo, Remodex, Omnara, Moshi, Termius, VibeTunnel, Parsec và Apollo chưa được đọc sâu.
