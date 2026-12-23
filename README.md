# Z Deck

Banyak akun Muse (https://muse.ai) dalam satu jendela. Klik akun di
sidebar buat ganti akun — tidak perlu login ulang, sesi tiap akun kepisah
total, dan **VPN-nya per akun**: akun A bisa keluar lewat Belanda, akun B
langsung tanpa VPN, akun C lewat Amerika. Mereka tidak saling mengganggu.

Yang tampil di dalam aplikasi adalah **halaman Muse asli** akun yang
dibuka — bukan chat buatan ulang. Tidak ada fitur chat grup dan tidak
ada navigasi bawah. Sengaja.

Tampilannya sama kayak versi Android: **bar atas gelap** (hamburger,
nama akun aktif, tombol muat ulang + layar penuh video, status VPN di
kanan), hamburger membuka sidebar buat gonta-ganti akun. Pengaturannya
**satu panel terpusat** dengan konsep Muse Deck: di sidebar ada
**Jalur internet** akun aktif (status VPN, IP keluar, impor file .conf)
dan menu **Privasi, Tes kebocoran, Bahasa, Pembaruan, Diagnostik,
Unduhan, Notifikasi, Ulangi tour**. Bedanya dari Android: di Mac
**VPN tetap per akun**, jadi Jalur internet itu milik akun yang sedang
dibuka.

Fitur lain: **notifikasi approval** (Mac bunyi kalau kartu approval
muncul, termasuk di akun lain yang tidak tidur), **badge angka** di
sidebar kalau akun lain ada balasan/approval menunggu, **cek update
otomatis**, ingat akun terakhir dibuka, mode gelap/terang mengikuti
sistem, tombol layar penuh video mengikuti bentuk videonya (vertikal
tetap tegak), dan unduhan dari halaman Muse — termasuk gambar/video
link blob — masuk **folder Unduhan (Downloads)** Mac. File juga bisa
**drag-drop langsung** dari Finder ke halaman Muse.

## Cara build (di GitHub Actions, tanpa npm di komputermu)

Kamu tidak perlu install apa-apa di Mac buat build. Semua dibuild di
GitHub:

1. Buat repo baru di GitHub (private juga boleh), lalu upload isi folder
   source ini ke repo itu (branch `main`).
2. Buka tab **Actions** di repo → workflow **Build Z Deck macOS DMG** →
   **Run workflow**. (Push ke `main` juga otomatis menjalankan build.)
3. Tunggu sampai hijau (biasanya beberapa menit), lalu unduh artifact-nya:
   - `z-deck-macos-arm64` — buat Mac **Apple Silicon** (M1/M2/M3/M4)
   - `z-deck-macos-x64` — buat Mac **Intel**
4. Di dalam artifact ada file `.dmg`. Pilih yang cocok dengan Mac kamu;
   salah pilih biasanya aplikasi tidak mau jalan.

Tidak ada secret/token yang perlu disiapkan di GitHub. Satu-satunya
dependency npm adalah Tauri CLI, dan itu diinstall di dalam CI, bukan di
komputermu.

## Cara install DMG

1. Buka file `.dmg`, seret **Z Deck 2** ke folder **Applications**.
   Namanya sengaja beda dari versi lama supaya **berdampingan, tidak
   menimpa**: Z Deck lama tetap ada buat balik kalau perlu. Data
   akun/VPN sama dengan versi lama; tutup satu dulu sebelum membuka
   yang lain.
2. Aplikasi ini **belum ditandatangani** (unsigned), jadi macOS akan
   menolak klik pertama. Klik kanan ikon Z Deck 2 → **Open** → **Open**
   lagi di dialog peringatan. Cukup sekali; setelah itu buka seperti biasa.
3. Butuh **macOS 14** atau lebih baru.

## Cara tambah akun + login Gmail

1. Klik **+ Tambah akun**. Halaman Muse asli akun baru langsung
   tampil di dalam aplikasi buat login — tidak dilempar ke browser
   luar. Nama dan VPN diatur belakangan lewat hamburger →
   **Pengaturan** (satu panel buat semua akun).
2. Login seperti biasa —
   pakai tombol login Gmail/Facebook/Apple/Microsoft. Jendela login
   (popup) tetap di dalam aplikasi, dengan profil dan rute akun yang
   sama. Sesudah login, halaman Muse aslinya langsung yang dipakai.
3. Ulangi buat akun berikutnya. Tiap akun punya profil browser sendiri,
   jadi cookie/sesi tidak akan nyampur antar akun.
4. Ganti akun = klik namanya di sidebar, halaman Muse asli akun itu
   yang tampil. **Muat ulang** buat muat ulang halaman akun,
   **Tidurkan/Bangunkan** ada di panel Pengaturan.

Link ke situs lain yang kamu klik di dalam Muse akan kebuka di browser
sistem, bukan menggantikan halaman akun. Tab pixel/tracking
(fbthirdpartypixel.com, connect.facebook.net) ditolak diam-diam dan tidak
akan kebuka sendiri.

## Cara VPN per akun

Tiap akun pilih rutenya sendiri di panel **Pengaturan** yang satu itu
(kartu akunnya ada di dalam panel yang sama):

- **Langsung** — tanpa VPN, pakai IP asli kamu.
- **WireGuard** — akun itu saja yang lewat tunnel VPN. Akun lain tidak
  terpengaruh sama sekali.

Buat menyalakan WireGuard:

1. Ambil file konfigurasi WireGuard (`.conf`) dari provider VPN kamu,
   satu file per lokasi/negara. Provider yang bisa kasih `.conf` manual:
   **Proton** (termasuk paket gratis), **Windscribe**, **Surfshark**,
   **NordVPN**, **Mullvad**. **ExpressVPN dan PIA tidak bisa** — mereka
   tidak menyediakan konfigurasi WireGuard manual, jadi tidak ada yang
   bisa diimpor.
2. Di Z Deck: **Pengaturan** → kartu akunnya → isi **Label negara**
   (mis. "Belanda") → pilih file `.conf`-nya (atau tempel isinya) →
   **Impor & hubungkan**.
3. Z Deck menyambungkan tunnel khusus akun itu, lalu **membuktikan IP
   keluarnya berubah** sebelum halaman akun ditampilkan. Kalau tunnel
   gagal atau IP-nya tidak berubah, akun itu **diblokir** (halaman
   ditahan, ada pesan errornya) — tidak akan diam-diam jatuh ke IP asli.
   Akun lain tetap jalan normal.
4. Badge di sidebar/topbar nunjukin rute + IP keluar tiap akun. Tombol
   **Tes IP** di Pengaturan ngecek ulang IP langsung vs IP keluar akun
   itu; kalau buktinya gagal, akun diblokir lagi demi keamanan.
5. Ganti negara = impor `.conf` baru di akun yang sama. Balik ke tanpa
   VPN = pilih **Langsung** (konfigurasi tersimpan tetap ada, bisa
   dinyalakan lagi tanpa impor ulang). Hapus akun = login, profil, dan
   konfigurasi VPN akun itu ikut terhapus.

Catatan jujur soal bukti IP: VPN dianggap terbukti kalau IP keluar lewat
tunnel berhasil terbaca **dan** berbeda dari IP langsung. Kalau IP
langsungnya sendiri tidak terbaca (mis. jaringan lagi aneh) tapi IP lewat
tunnel terbaca, itu diterima sebagai bukti — trafiknya jelas lewat tunnel.

## Peringatan soal file .conf

File `.conf` berisi **kunci privat** — perlakukan seperti password:

- Jangan kirim ke siapa pun, jangan upload ke tempat publik, jangan
  commit ke git (`.gitignore` di repo ini sudah memblokir `*.conf`).
- Di Z Deck, isi `.conf` yang sudah dibersihkan disimpan di folder data
  aplikasi dengan izin file 0600 (hanya user kamu yang bisa baca),
  tidak pernah ditampilkan lagi di antarmuka, dan tidak masuk log.
- Kalau file `.conf` kamu bocor, buat konfigurasi baru di provider dan
  hapus yang lama.

## Batas yang belum teruji (jujur-jujuran)

- Source ini ditulis dan dicek sebatas yang bisa dicek tanpa Mac
  (syntax JS, validasi JSON/YAML, unit test Rust ditulis tapi **belum
  dijalankan** karena mesin pengembangan tidak punya cargo). Build
  pertamanya adalah di GitHub Actions; kalau ada error compile, itu
  yang pertama harus dibereskan.
- **Belum pernah dicoba di Mac kamu.** Login Gmail asli, popup auth,
  tunnel WireGuard asli dari provider, dan perilaku macOS terhadap DMG
  unsigned hanya bisa dibuktikan di mesin kamu dengan akunmu sendiri.
- Target utama macOS (Apple Silicon + Intel, macOS 14+). Kode Linux
  disiapkan (profil per folder), Windows belum jadi target — terutama
  soal proxy per webview di WebView2 — jadi jangan anggap build Windows
  pasti jalan.
- Tes IP memakai layanan echo IP publik (ipify/icanhazip) lewat rute
  akun itu; kalau layanan itu lagi down, VPN bisa ikut dianggap gagal
  dan akun diblokir sampai tes berikutnya berhasil.
- Menghapus akun menghapus profil browser lewat API sistem; kalau macOS
  menolak, sisa data profil bisa tertinggal di store sistem tapi tidak
  bisa diakses lagi dari Z Deck (kunci profilnya sudah dibuang).

## Buat yang mau ngoprek

- Frontend vanilla HTML/CSS/JS di `src/` (tanpa build step).
- Rust di `src-tauri/src/`: `lib.rs` (akun/webview/rute),
  `forwarder.rs` (SOCKS5 per akun),
  `wg.rs` (parser `.conf` whitelist ketat), `tunnel.rs` (wireproxy
  sidecar + probe IP), `nav.rs` (kebijakan navigasi/pixel).
- Mesin VPN-nya wireproxy (userspace WireGuard), versi + SHA-256 dipin
  di `scripts/fetch-wireproxy.mjs`, binary tidak masuk git.
- Aturan arsitektur yang dikunci ada di `AGENTS.md`.



<!-- build ulang DMG x64: antrean runner macOS membatalkan job sebelumnya -->

<!-- build ulang DMG x64 update Mac: antrean runner membatalkan job build-18 -->

<!-- build ulang DMG x64 update Mac: job x64 build-20 dibatalkan antrean, arm64 sukses -->

<!-- build ulang DMG x64 update Mac: job x64 build-21 dibatalkan antrean lagi -->

<!-- build ulang DMG x64 update Mac: kedua job build-22 dibatalkan antrean -->

<!-- build ulang DMG x64 update Mac: job x64 build-23 dibatalkan antrean lagi -->

<!-- build ulang DMG x64 perbaikan tampilan Mac: kedua job build-25 dibatalkan antrean -->
