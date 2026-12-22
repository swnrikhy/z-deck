# Z Deck

Banyak akun Muse (https://muse.ai) dalam satu jendela. Klik akun di
sidebar buat ganti akun — tidak perlu login ulang, sesi tiap akun kepisah
total, dan **VPN-nya per akun**: akun A bisa keluar lewat Belanda, akun B
langsung tanpa VPN, akun C lewat Amerika. Mereka tidak saling mengganggu.

Chat-nya **tampilan buatan Z Deck sendiri** di dalam aplikasi, per akun —
bukan halaman muse.ai yang dimuat apa adanya. Tidak ada fitur chat grup
di aplikasi ini. Sengaja.

Pengaturannya **satu panel terpusat**: semua akun diatur di panel
Pengaturan yang sama, tidak pisah-pisah per akun.

## Cara kerja chat-nya (jujur-jujuran)

Akun Muse konsumen tidak punya API chat publik yang bisa dipanggil
aplikasi ini. Jadi di belakang layar tiap akun tetap punya halaman
muse.ai-nya sendiri (profil login kepisah, VPN per akun) sebagai
"mesin" tersembunyi: Z Deck mengetikkan pesanmu ke kotak chat akun itu
dan membaca balasannya, lalu menampilkannya di tampilan chat Z Deck.

Batasnya:

- Akun harus sudah login dan sedang membuka chat yang dimaksud.
  Login-nya lewat tombol **Halaman Muse asli** (halaman aslinya cuma
  muncul buat login / fitur halaman, ada banner buat balik ke chat).
- Fitur halaman seperti lampiran file, artifact, kartu persetujuan,
  dan widget tidak dibuat ulang di chat Z Deck — pakai halaman asli
  buat itu.
- Balasan dibaca dari tampilan halaman Muse; kalau Muse mengubah
  tampilannya, chat bisa gagal membaca dan Z Deck akan bilang gagal
  (tidak mengarang balasan). Riwayat yang tampil adalah yang terbaca
  dari chat yang sedang terbuka di akun itu.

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

1. Buka file `.dmg`, seret **Z Deck** ke folder **Applications**.
2. Aplikasi ini **belum ditandatangani** (unsigned), jadi macOS akan
   menolak klik pertama. Klik kanan ikon Z Deck → **Open** → **Open**
   lagi di dialog peringatan. Cukup sekali; setelah itu buka seperti biasa.
3. Butuh **macOS 14** atau lebih baru.

## Cara tambah akun + login Gmail

1. Klik **+ Tambah akun**. Panel Pengaturan (satu panel buat semua akun)
   kebuka; ganti namanya biar gampang dikenali (mis. "Akun utama",
   "Akun Belanda"), atur VPN-nya kalau mau, lalu **Tutup**.
2. Halaman Muse asli akun itu muncul buat login. Login seperti biasa —
   pakai tombol login Gmail/Facebook/Apple/Microsoft. Jendela login
   (popup) tetap di dalam aplikasi, dengan profil dan rute akun yang
   sama. Sesudah login, klik **Balik ke chat Z Deck**.
3. Ulangi buat akun berikutnya. Tiap akun punya profil browser sendiri,
   jadi cookie/sesi tidak akan nyampur antar akun.
4. Ganti akun = klik namanya di sidebar, chat akun itu yang tampil.
   **Reload** buat muat ulang mesin akun, **Tidurkan/Bangunkan** ada di
   panel Pengaturan.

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
- Rust di `src-tauri/src/`: `lib.rs` (akun/webview/rute), `chat.rs`
  (jembatan chat custom per akun), `forwarder.rs` (SOCKS5 per akun),
  `wg.rs` (parser `.conf` whitelist ketat), `tunnel.rs` (wireproxy
  sidecar + probe IP), `nav.rs` (kebijakan navigasi/pixel).
- Mesin VPN-nya wireproxy (userspace WireGuard), versi + SHA-256 dipin
  di `scripts/fetch-wireproxy.mjs`, binary tidak masuk git.
- Aturan arsitektur yang dikunci ada di `AGENTS.md`.


