# Soát vé Hùng Vương Concert: GAME ON (Rust)

Phần mềm soát vé bằng mã QR viết bằng **Rust** — đóng gói gọn thành **1 file thực thi duy nhất (`soatve.exe`)** đã nhúng sẵn giao diện web (nén gzip sẵn), SQLite và SSL/TLS, không cần cài Node.js, không cần OpenSSL. **Một laptop** làm máy chủ, **điện thoại** của nhân viên dùng để quét vé. Tất cả chạy qua Wi-Fi tại chỗ, **không cần Internet**.

---

## 1. Mở phần mềm trên laptop

### Trên Windows (64-bit) — không cần cài Node.js / Rust
- **Cách 1 (1 file duy nhất):** Tải trực tiếp file `soatve.exe` ngay trong kho này (hoặc trong mục [Releases](https://github.com/KaingP/Checkin-Rust/releases)), đặt vào một thư mục riêng (ví dụ Desktop) rồi **nhấp đúp `soatve.exe`**.
- **Cách 2 (kèm script tự mở tường lửa LAN):** Tải `SoatVe-GameOn-Windows-x64.zip` trong [Releases](https://github.com/KaingP/Checkin-Rust/releases) (hoặc nút **Code → Download ZIP**), giải nén ra thư mục rồi **nhấp đúp `start.bat`**.
  - Lần đầu Windows hỏi quyền tường lửa: bấm **Yes** (hoặc **Allow access**). Nếu bấm No, điện thoại sẽ không kết nối được.
  - Nếu hiện màn hình xanh "Windows protected your PC": bấm **More info → Run anyway**.

### Trên macOS (chạy cả Apple Silicon M1–M4 và Intel)
- **Cách 1 (khuyên dùng — không cần cài Rust):** Tải file `SoatVe-GameOn-macOS-universal.zip` trong mục [Releases](https://github.com/KaingP/Checkin-Rust/releases), giải nén ra thư mục rồi **nhấp đúp `start.command`**.
  - Lần đầu nếu macOS chặn ứng dụng chưa ký: bấm **chuột phải vào `start.command` → Open → Open** (hoặc mở Terminal trong thư mục đó và chạy `xattr -cr .`).
- **Cách 2 (chạy từ mã nguồn):** Nếu máy đã cài Rust (`https://rustup.rs`), giải nén mã nguồn rồi nhấp đúp `start.command` — lần đầu sẽ tự biên dịch `cargo build --release`, các lần sau chạy tức thì hoàn toàn offline.

Sau khi mở, trình duyệt sẽ tự bật **trang quản lý** và hiện cửa sổ terminal chứa **mã QR** để nhân viên kết nối.

> ⚠️ **Không được đóng cửa sổ đen / Terminal.** Đóng cửa sổ đó là tắt phần mềm.
> Nếu lỡ đóng trình duyệt, chỉ cần nhấp đúp `start.bat` / `soatve.exe` (Windows) hoặc `start.command` (macOS) lần nữa để mở lại trang quản lý.

---

## 2. Chuẩn bị trước giờ mở cổng

1. Nếu còn dữ liệu chạy thử, bấm **Xóa tất cả** để xóa hết.
2. Bấm **Nhập file**, chọn file danh sách vé (`.json` hoặc `.csv`). Sau đó kiểm tra tổng số vé hiện trên trang có đúng không.
3. Cắm sạc laptop và tắt chế độ ngủ (Sleep), để máy không tự tắt giữa chừng.
4. Cho mỗi nhân viên kết nối điện thoại (mục 3) và **thử quét 1 vé**.

---

## 3. Kết nối điện thoại của nhân viên

1. Kết nối điện thoại vào **cùng Wi-Fi** với laptop.
2. Mở **Camera** trên điện thoại và quét **mã QR** trong cửa sổ đen trên laptop, rồi bấm vào đường link hiện ra.
3. Điện thoại sẽ báo trang "không an toàn" hoặc "không riêng tư". **Đây là chuyện bình thường**, cứ bấm tiếp:
   - **iPhone:** bấm **Hiển thị chi tiết** → **Truy cập trang web này**.
   - **Android:** bấm **Nâng cao** → **Tiếp tục truy cập**.
4. Bấm nút đỏ **Cổng soát vé**, rồi bấm **Cho phép** khi được hỏi dùng Camera.

> **Mẹo cho iPhone:** trong Safari, bấm nút **Chia sẻ** → **Thêm vào Màn hình chính**. Lần sau chỉ cần bấm biểu tượng "Soát vé" trên màn hình, trang sẽ mở toàn màn hình, dễ thao tác hơn.

---

## 4. Quét vé

Đưa mã QR trên vé của khách vào giữa khung quét. Kết quả hiện ở phía trên màn hình:

| Màn hình hiện | Ý nghĩa | Cần làm gì |
| :--- | :--- | :--- |
| 🟩 **HỢP LỆ — Mời vào** | Vé đúng, chưa dùng | Mời khách vào. Máy tự quét vé tiếp theo sau khoảng 1,5 giây. |
| 🟥 **ĐÃ SOÁT** | Vé này đã được dùng rồi, có ghi giờ đã vào | Không cho vào. Báo ban tổ chức nếu khách thắc mắc. |
| 🟥 **VÉ BỊ HỦY** | Vé đã bị hủy | Không cho vào. |
| 🟥 **KHÔNG TÌM THẤY VÉ** | Mã QR không có trong danh sách | Không cho vào. Kiểm tra lại vé của khách. |
| 🟥 **LỖI KẾT NỐI** | Điện thoại bị mất Wi-Fi | Kiểm tra Wi-Fi rồi quét lại. |

- **Vé có ghi chú** (ví dụ khách được tặng quà): máy **không tự quét tiếp**. Đọc ghi chú, xử lý xong thì bấm **Xác nhận**.
- Muốn quét ngay mà không chờ, chạm vào ô kết quả.
- Thiếu sáng thì bấm **Flash** để bật đèn. iPhone không bật được Flash từ trang web; hãy bật đèn pin trong Trung tâm điều khiển.
- Bấm **Dừng quét** để tắt camera và quay về trang quản lý.

---

## 5. Trang quản lý

- **Thanh tiến độ** cho biết đã có bao nhiêu khách vào trên tổng số vé.
- Bấm **Tất cả / Đã soát / Chưa soát** để lọc danh sách vé.
- **Ô tìm kiếm:** gõ mã vé, tên, số điện thoại hoặc mã đơn hàng.
- **Khách bị hỏng mã QR:** tìm vé của khách, bấm vào ô **Chưa soát ▼** rồi chọn **Đã soát**.
- **Thêm ghi chú cho vé:** bấm vào vé để mở chi tiết, rồi sửa ghi chú. Ghi chú sẽ hiện lên khi quét vé đó.
- **Lịch sử quét:** xem 20 lượt quét gần nhất.
- Bấm **Tải lại** để cập nhật số liệu mới nhất.

Trên điện thoại, các nút Nhập file, Lịch sử quét, Backup DB và Xóa tất cả nằm trong nút **⋮** ở góc trên.

---

## 6. Sau sự kiện: lưu dữ liệu

- Bấm **Backup DB** để tải bản sao toàn bộ dữ liệu soát vé về máy.
- Phần mềm cũng tự sao lưu 5 phút một lần, nên laptop có tắt đột ngột cũng không mất dữ liệu.

> ⚠️ **Dữ liệu vé chứa thông tin cá nhân của khách. Tuyệt đối không đưa lên Internet** (Google Drive, Zalo, Facebook, email…). Chỉ chép qua USB.

---

## 7. Wi-Fi tại sự kiện

- Laptop và tất cả điện thoại phải dùng **cùng một mạng Wi-Fi**.
- Nếu dùng router riêng, cần **tắt tính năng "AP Isolation" / "Client Isolation"** trong cài đặt router. Nếu tính năng này bật, điện thoại sẽ không thấy laptop.
- Không có router: bật **Mobile Hotspot** trên laptop cho điện thoại kết nối vào, rồi tắt và mở lại phần mềm.
- **Đổi sang Wi-Fi khác** thì phải tắt và mở lại phần mềm, sau đó nhân viên quét lại mã QR mới.

---

## 8. Gặp sự cố

| Gặp chuyện gì | Làm thế nào |
| :--- | :--- |
| Điện thoại hiện dòng đỏ **MẤT KẾT NỐI ĐẾN MÁY CHỦ** | Kiểm tra điện thoại còn kết nối Wi-Fi, rồi bấm **Tải lại**. |
| Điện thoại không mở được trang | Kiểm tra điện thoại và laptop cùng Wi-Fi, và router đã tắt AP Isolation (mục 7). Nếu vẫn không được, tắt rồi mở lại phần mềm và bấm **Yes** khi Windows hỏi quyền. |
| iPhone không mở được camera | Vào **Cài đặt → Safari → Camera**, chọn **Cho phép**, rồi mở lại trang. |
| Nhấp `start.bat` mà không thấy gì | Kiểm tra đã **giải nén** file `.zip` chưa. Không chạy trực tiếp bên trong file `.zip`. |
| Cửa sổ đen báo "đang chạy ở một cửa sổ khác" | Phần mềm đang chạy sẵn rồi, cứ dùng tiếp trang quản lý. |
| Laptop hết pin hoặc bị tắt | Bật lại máy và nhấp đúp `start.bat`. Dữ liệu đã soát vẫn còn nguyên. |

---

## 9. Lệnh dành cho kỹ thuật viên (Rust CLI)

```bash
# Chạy máy chủ soát vé (HTTPS + HTTP redirect)
cargo run --release
# hoặc chạy binary đã biên dịch:
./target/release/soatve

# Nhập danh sách vé từ JSON hoặc CSV qua dòng lệnh
./target/release/soatve import path/to/tickets.json

# Xuất báo cáo JSON và CSV (mặc định lưu vào data/)
./target/release/soatve export [thu_muc_dich]

# Tạo gói phát hành (.zip) siêu gọn cho Windows
pwsh -File scripts/build-release.ps1
```
