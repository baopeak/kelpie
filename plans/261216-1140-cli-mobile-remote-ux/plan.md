---
title: "Coding CLI & Mobile Remote UX: ổn định bàn phím, phân tách Input/Output và thao tác nhanh"
description: "Tối ưu trải nghiệm giao diện Coding CLI (desktop & mobile) và điều khiển từ xa (remote session, browser takeover, remote screen): triệt tiêu lỗi bàn phím ảo nhảy lên xuống, phân tách trực quan Input/Output/Tool/TUI footer, thu gọn chrome thừa và tăng tốc thao tác một tay."
status: in_progress
priority: P1
effort: "~12d (5 phases độc lập)"
tags: [ui, ux, mobile, phone, cli, terminal, remote, screen, keyboard, viewport]
created: 2026-12-16
---

# Tối ưu giao diện Coding CLI & Mobile Remote

Cơ sở phân tích (đối chiếu 4 ảnh chụp thực tế trên bản `0.1.48` / `origin/master` @ `ed7998b1` với mã nguồn):
[plans/reports/ui-analysis-261216-cli-mobile-remote.md](../reports/ui-analysis-261216-cli-mobile-remote.md).

## Mục tiêu đầu ra

1. **Bàn phím ảo không bao giờ nhảy lên xuống ngoài ý muốn** khi chuyển qua lại giữa bàn phím, thanh phím tắt và khung hình remote (cả Remote Screen, Browser Takeover lẫn Session View trên iOS Safari/PWA và Android Chrome).
2. **Phân biệt rõ Input vs Output chỉ trong 1 giây liếc mắt** trên cả Mobile lẫn Desktop Coding CLI: câu lệnh người dùng gửi nổi bật (nhãn + vạch nhấn Kelpie Rust), phân tách khỏi log công cụ, nội dung trả lời chính, bản nháp đang gõ dở trên TUI và thanh trạng thái TUI.
3. **Thu hồi >100px diện tích đọc trên Mobile + tăng tốc thao tác remote một tay**: gom chrome thừa, tự động sinh nút bấm 1 chạm từ gợi ý TUI (`Esc×2`, `Ctrl+O`, `⇧Tab`), có `⌫` (Backspace), tổ hợp `Ctrl+chữ` không cần bật bàn phím ảo, và chuyển phiên nhanh ngay trên Header.
4. **Desktop Coding CLI gọn mắt, dễ điều hướng phiên dài**: thanh ghim câu lệnh gần nhất, vạch đánh dấu lượt hỏi bên thanh cuộn, tùy chọn khung nhập cố định tách biệt (Docked Composer) và khử trùng lặp thanh trạng thái quota ở đáy màn hình.
5. **Điều khiển Remote Screen nhanh như app native**: đổi cửa sổ/màn hình không cần dừng luồng, cuộn mượt ngay khi đang phóng to 2×–4×, và dán nguyên khối qua clipboard máy tính không vỡ thụt dòng IDE.

## Bảng phân chia Phase

Mỗi Phase tách nhánh riêng từ `origin/master`, tự biên dịch và có kiểm thử riêng. **4 Phase đầu không phá vỡ giao thức dây (`wire`) hiện có**; chỉ Phase 5 (clipboard & đổi mục tiêu live) bổ sung verb mới theo đúng bảng đóng của `kelpied`.

| # | Phase | Tầng ảnh hưởng | Ưu tiên | Ước lượng | Phụ thuộc | API mới | Trạng thái |
|---|---|---|---|---|---|---|---|
| 1 | [Khóa ổn định bàn phím & đồng bộ Visual Viewport](phase-01-keyboard-stability-and-viewport-lock.md) | phone (`app/phone`) | P0 | 2d | — | không | done |
| 2 | [Phân tách Input/Output & Chế độ đọc cho Mobile CLI](phase-02-mobile-cli-structured-blocks-and-io-clarity.md) | phone (`app/phone`), tùy chọn daemon nhẹ | P0 | 3d | 1 | không | done |
| 3 | [Thao tác nhanh một tay & Thu gọn khung trên Mobile](phase-03-mobile-fast-remote-controls-and-compact-chrome.md) | phone (`app/phone`) | P1 | 2d | 1, 2 | không | done |
| 4 | [Desktop Coding CLI: phân tách Input/Output, Pinned Prompt & Docked Composer](phase-04-desktop-coding-cli-io-markers-and-turn-rail.md) | desktop (`app/src`), daemon nhẹ (prompt event) | P1 | 2.5d | — (song song được với 1–3) | không (additive event) | done |
| 5 | [Remote Screen & Takeover: đổi cửa sổ live, cuộn khi zoom & dán clipboard](phase-05-remote-screen-ergonomics-and-clipboard-bridge.md) | phone, daemon (`kelpied`), helper (`kelpie-screen`), `kelpie-proto` | P2 | 2.5d | 1 | phần phone: không (`sc_paste` sidecar: +1, để riêng) | partial (phone done; `sc_paste` OS sidecar pending Win+macOS parity) |

### Đồ thị phụ thuộc

```mermaid
flowchart LR
  P1["Phase 1: Ổn định bàn phím & Viewport (P0)"] --> P2["Phase 2: Input/Output & Chế độ đọc Mobile CLI (P0)"]
  P2 --> P3["Phase 3: Thao tác nhanh 1 tay & Thu gọn Mobile (P1)"]
  P1 --> P5["Phase 5: Remote Screen live switch, zoom scroll & clipboard (P2)"]
  P4["Phase 4: Desktop CLI Input/Output, Pinned Prompt & Docked Composer (P1)"]
```

## Bất biến kiến trúc bắt buộc tuân thủ

- **Không phá vỡ đường truyền terminal nhị phân trên Desktop**: mọi cải tiến Input/Output trên `TerminalPane` giữ nguyên luồng binary `Channel` → `xterm.js` + WebGL, không chặn PTY reader (`AGENTS.md`).
- **Không tạo hai nguồn ghi (two writers) cho một hội thoại**: Mobile Smart Reader (Phase 2) phân tích trực tiếp từ `ScreenView` (`rows` + `styles`) mà `kelpied` đã đồng bộ, không tự mở phiên chat thứ hai đè lên phiên PTY đang chạy.
- **Tôn trọng kỷ luật hiệu năng `docs/brand.md`**: không thêm animation lặp liên tục (CSS `infinite`) vào terminal, badge hay thanh công cụ (chỉ `load-bar` 2px khi đang chờ tải).
- **Bảo mật & bảng verb đóng**: không mở proxy RPC chung; mọi verb mới ở Phase 5 khai báo tường minh trong `crates/kelpied/src/mobile/verbs.rs` dưới quyền `Permission::Control`, có chỉ báo trực quan trên desktop và tắt hoàn toàn khi thu hồi quyền.
- **Chuẩn tiếp cận & song ngữ EN + VI**: mọi nút chạm tối thiểu `44×44px` (`--tap`), mọi ô nhập liệu giữ `16px` (`--fs-field`) để iOS Safari không tự zoom khi focus; toàn bộ chuỗi hiển thị cập nhật đủ `app/src/locales/vi/*.json` và vượt `pnpm i18n:check`.
- **Cô lập daemon khi test**: mọi kịch bản E2E chạy với `KELPIE_ENDPOINT` và `KELPIE_DATA_DIR` cô lập, tuyệt đối không đụng daemon mặc định của người dùng.

## Ma trận quyết định thiết kế (cần người dùng xác nhận nếu muốn đổi mặc định)

| # | Điểm quyết định | Mặc định đề xuất | Lý do |
|---|---|---|---|
| Q1 | Chạm vào khung hình máy tính trong Remote Screen khi bàn phím ảo đang mở | **Giữ nguyên bàn phím ảo (Pinned)**; chỉ hạ bàn phím khi bấm nút `⌨↓` hoặc nút đóng bàn phím hệ điều hành | Triệt tiêu 100% cảnh bàn phím tụt xuống rồi bật lên mỗi lần click giữa màn hình PC và ô gõ chữ. |
| Q2 | Chế độ xem mặc định của phiên Coding CLI (`claude`, `devin`, `codex`, `gemini`...) trên Mobile | **Chế độ đọc thông minh (Smart View)** có nút 1 chạm chuyển về `Raw TUI`; phiên `shell` thuần luôn mặc định `Raw` | Phân biệt ngay Input/Output, khử vỡ dòng kép tiếng Việt, thu gọn 7 dòng chân TUI, nhưng vẫn về được màn hình gốc bất cứ lúc nào (cho `vim`/`htop`). |
| Q3 | Hành vi chạm 1 lần vào `QuickChips` (`yes`, `no`, `continue`, `/compact`) khi bàn phím đang đóng | **Gửi trực tiếp (có nút Hoàn tác/Xác nhận nhẹ) hoặc chèn không bật bàn phím**; riêng chip tiền tố (`@`, `/`) thì chèn và mở bàn phím | Bấm `yes`/`continue` không còn làm bàn phím nhảy lên +336px rồi tụt xuống -336px. |
| Q4 | Thanh trạng thái quota đáy cửa sổ Desktop khi đang mở pane Claude Code có sẵn statusline | **Tự thu gọn thanh quota trùng lặp trên Kelpie status bar** thành 1 chip tổng gọn (có tùy chọn bật/tắt trong Settings) | Bỏ hiện tượng 2 thanh quota xếp chồng gây rối mắt ở đáy Ảnh 4. |
| Q5 | Dán nguyên khối (`Paste Block`) qua clipboard máy tính ở Phase 5 | **Chỉ ghi clipboard + gửi `Ctrl+V`/`⌘V` (write-only)**, không tự đọc clipboard PC về điện thoại nếu chưa bật công tắc riêng | Giữ nguyên tắc tối thiểu lộ dữ liệu mật (mật khẩu/token trên PC) trong `docs/architecture.md`. |

## Tiêu chí nghiệm thu tổng thể

- [ ] **Phase 1**: Chạm luân phiên 10 lần giữa khung hình Remote Screen ↔ thanh phím tắt ↔ ô nhập chữ ↔ nút Gửi trên cả iOS (Safari + Home Screen PWA) và Android Chrome → **0 lần bàn phím tự tụt/nhảy**, không lệch hit-test, không trôi mất Header trong `SessionView`.
- [ ] **Phase 2**: Mở lại chính các phiên Devin và Claude Code trên Mobile → Câu lệnh người dùng tách khối riêng (vạch Rust + nhãn `Bạn`), nháp TUI có `[Image #8..10]` hiển thị thẻ cảnh báo rõ ràng, chân TUI 7 dòng gọn còn 1 dòng có thể bung ra, bảng ASCII cuộn ngang nguyên vẹn, câu tiếng Việt không còn dòng mồ côi 2 từ.
- [ ] **Phase 3**: Diện tích hiển thị terminal trên iPhone 390×844 tăng tối thiểu **+100px** (khi chưa mở phím) và **+140px** (khi mở phím, tính cả thu gọn chân TUI); có nút 1 chạm `Ngắt (Esc×2)`, `Mở chi tiết (Ctrl+O)`, `⌫`, bảng chữ phụ sau `Ctrl`, và chuyển phiên `Devin ↔ Claude` trong ≤ 2 chạm.
- [ ] **Phase 4**: Trên Desktop `TerminalPane`, luôn thấy câu lệnh gần nhất ở thanh ghim đầu pane, nhảy mượt giữa các lượt hỏi (cả lệnh gửi từ điện thoại), có nút ghim Khung nhập tách biệt dưới đáy pane, và đáy cửa sổ không còn lặp 2 tầng thanh quota.
- [ ] **Phase 5**: Đổi cửa sổ/màn hình ngay trong phiên Remote Screen Live; cuộn mượt khi zoom 2.5× không cần bấm `Fit`; dán đoạn code 50 dòng vào IDE từ xa nguyên vẹn indent trong < 100ms.
- [ ] **Kiểm định kỹ thuật**: `cd app && pnpm typecheck && pnpm test && pnpm i18n:check && pnpm build:phone`, `cargo test -p kelpie-proto -p kelpied`, cập nhật `scripts/e2e/screen_phone.py` và `scripts/e2e/phone_tour.py` (0 nút < 44px, 0 ô nhập < 16px, chạy trên daemon cô lập).
