# Changelog

All notable changes to **RustCord** will be documented in this file.

## [0.2.0] - 2026-12-26

### Added
- **Dual UI Style Architecture (`Glass (Klasik)` & `Clean`):**
  - Menambahkan enum `UiStyle { glass, clean }` dan resolver token dinamis di `ThemeTokens` (`tokens.slint`) sehingga seluruh komponen bersama (`VolumeSlider`, `ProgressSeekBar`, `ArtistLink`, `SidePanel`, `ContentArea`, `FullscreenPlayerView`, `MiniPlayerWindow`) beradaptasi otomatis tanpa duplikasi logika Rust.
  - Menambahkan `CleanShell.slint` (`crates/ui/ui/clean/CleanShell.slint`): sidebar kiri `232px` yang dapat diciutkan menjadi `72px` (`sidebar_collapsed`), sticky top bar `56px`, player bar solid 3-zona `76px` di bagian bawah, dan `SidePanel` kanan `340px` yang mendorong konten pada layar lebar (overlay pada layar sempit `< 1100px`).
  - Memastikan shell tidak aktif tidak di-instantiate (`if !ThemeTokens.is-clean` vs `if ThemeTokens.is-clean`) agar zero overhead instance Slint.
- **Kustomisasi Gaya `Clean` (`Pengaturan > Umum > Tampilan & Gaya Antarmuka`):**
  - Dua kartu pratinjau visual (`Glass (Klasik)` dan `Clean`) dengan switching langsung (crossfade `200ms`, tanpa restart, menjaga pemutaran/antrean/scroll/panel).
  - Pemilih mode warna (`Gelap`, `Terang`, `Ikuti Sistem` via Windows `AppsUseLightTheme`), 6 preset warna aksen (`Burgundy`, `Crimson`, `Ocean`, `Emerald`, `Amber`, `Monochrome`) + mode `Ikuti Cover Lagu` (`clean-cover-accent`), kepadatan (`Nyaman` / `Kompak`), dan skala teks (`Normal` / `Besar`), semuanya dipersistensikan di `UiPreferences` (`settings.toml`).
  - Tombol cepat ganti gaya di header (`Gaya: Clean` / ikon palet), pintasan `Ctrl+Shift+T`, dan item menu pada System Tray Windows.
- **Tata Letak Konten & Pemutar Gaya `Clean`:**
  - Beranda `Clean`: chip filter horizontal (`Semua`, `Musik`, `Santai & Fokus`, `Podcast`), grid `Terputar terakhir` `2×4`, shelf horizontal `168px`, dan baris tabel lagu `52px` dengan garis pemisah halus dan durasi tabular.
  - Halaman Artis & Koleksi `Clean`: header datar dengan sampul `200×200` (lingkaran untuk Artis, `radius 12px` untuk Album/Playlist) dan judul `36px / 700`.
  - `FullscreenPlayerView` & `MiniPlayerWindow` adaptif `Clean`: permukaan solid datar (dengan tint sampul statis `<= 10%` di Fullscreen) dan Jendela Mini `420×150` dengan sampul `72px`.

## [0.1.7] - 2026-12-23

### Added
- **Optimasi Performa Saat Bermain Game (Tanpa Deteksi Otomatis):**
  - Menambahkan sakelar manual **`Mode ringan`** di `Pengaturan > Umum > Kinerja` (memaksa mode Shared, mematikan DSP/EQ/Enhanced, menghentikan render UI saat tidak fokus, dan mengaktifkan Windows EcoQoS).
  - Menambahkan opsi **`GPU hemat daya (Integrated)`** yang mendaftarkan `HKCU\Software\Microsoft\DirectX\UserGpuPreferences` (`GpuPreference=1;`) agar RustCord menggunakan GPU terintegrasi alih-alih berebut GPU diskrit dengan game.
  - Menambahkan pemilih **`Prioritas audio`** (`Normal` / `Tinggi` / `Pro`) di `Pengaturan > Audio` (default `Normal` dengan MMCSS `"Audio"`, bukan `"Pro Audio"`), serta peringatan `"Mode Exclusive dapat mengganggu audio game"` saat Bit-perfect/Exclusive aktif.
  - Menghentikan seluruh timer/animasi dekoratif saat jendela diminimalkan atau tersembunyi, menurunkan laju update UI saat tidak fokus, mengaktifkan `PROCESS_POWER_THROTTLING_EXECUTION_SPEED` (EcoQoS) saat diminimalkan/tidak fokus/`Mode ringan`, serta menetapkan `THREAD_PRIORITY_BELOW_NORMAL` untuk thread worker Tokio (`2` thread) dan single-thread decoder/DSP (`bitchord-decoder`).
- **Mode Hemat RAM (Penghancuran Sejati `MainWindow` di Mode Mini/Tray):** Saat `Jendela Mini` dibuka (dengan opsi `Tutup jendela utama saat Mini dibuka`, default aktif) atau saat masuk mode tray, instance `MainWindow`, timer UI-nya, model Slint, cache gambar memori (`ArtworkPipeline::clear_mem_caches`), cache artis/koleksi, dan hasil pencarian dibebaskan sepenuhnya lalu working set di-trim satu kali (`SetProcessWorkingSetSizeEx`). Mesin audio, antrean, SMTC, Discord RPC, lirik aktif, dan riwayat tetap berjalan; tombol `Perluas` membangun ulang `MainWindow` dari cache lokal/SQLite sambil memulihkan ukuran & posisi jendela.
- **System Tray Windows, Mode Latar Belakang & Pintasan Global:** Menambahkan ikon tray native (`crates/app/src/tray.rs`) dengan klik kiri toggle Mini, klik ganda buka `MainWindow`, tooltip lagu aktif, menu klik kanan (`Putar/Jeda`, `Berikutnya`, `Sebelumnya`, `Buka RustCord`, `Buka Jendela Mini`, `Mode latar belakang`, `Keluar`), notifikasi balon opsional saat ganti lagu, dialog konfirmasi tutup jendela (`Ke Tray` / `Keluar` / `Ingat pilihan saya`), opsi `Mulai dalam mode Mini/tray`, serta pintasan global opsional (`Ctrl+Alt+Spasi`, `Ctrl+Alt+Kanan`, `Ctrl+Alt+Kiri`, `Ctrl+Alt+M`).
- **Editor Lengkap `Pengaturan > Efek & EQ`:** Mengganti tab `Ekualiser` menjadi `Efek & EQ` dalam satu kolom maks `720px` berisi kartu **Enhanced Audio** (sakelar, A/B level-matched, slider intensitas, 5 gaya cepat, indikator `Level vs asli`), kartu **Lanjutan** collapsible (Bass Enhancer, Clarity + De-esser, Stereo Widener, Crossfeed, Dynamic Loudness, Limiter, Auto-EQ Genre), kartu **Ekualiser** (dropdown preset bawaan + kustom, grafik respons interaktif, slider Frek/Gain/Q & slider vertikal Graphic EQ menggantikan tombol kecil teks, Simpan/Ganti nama/Duplikat/Hapus/Ekspor JSON, Konversi ke Parametrik), kartu **Impor AutoEQ** dengan latar glass + placeholder + tombol `Pilih file...`, kartu **Limiter/Loudness/Crossfade**, serta banner + tombol `Matikan Bit-perfect` saat mode Bit-perfect aktif.
- **Desain Ulang Jendela Mini Frameless (`420×170`):** Jendela tanpa title bar Windows (`no-frame: true`, sudut membulat via DWM), drag di area kartu, resize 8 arah, penyimpanan ukuran & posisi terakhir, tombol window muncul saat hover (Tutup, Kompak, Pin, Lirik, Perluas), cover `80×80` rounded `12px`, kontrol 1 baris (`Prev`, `Play/Jeda 36px`, `Next`, seekbar, waktu, ikon speaker dengan popover slider volume vertikal `110px`), satu baris lirik aktif tersinkronisasi (crossfade 200ms + geser 6px, klik ke panel Lirik), serta mode responsif sempit & kompak.
- **Auto-Update GitHub Releases (`Pengaturan > Umum > Pembaruan Aplikasi`):** Menambahkan pemeriksaan rilis otomatis (maks 1x per 12 jam saat mulai dengan cache `ETag` `If-None-Match`), tombol `Periksa pembaruan`, filter rilis stabil/beta (`Terima versi beta`), lewati versi, banner non-intrusif + modal catatan rilis, validasi host HTTPS (`github.com` / `objects.githubusercontent.com`), verifikasi wajib SHA256 terhadap `checksums.txt` sebelum menjalankan installer `/SILENT /CLOSEAPPLICATIONS /RESTARTAPPLICATIONS`, serta notifikasi buka halaman rilis untuk mode portable.
- **Diagnosa Discord IPC Detail (`Pengaturan > Umum > Discord Rich Presence`):** Menampilkan hasil probe pipe `0–9`, pipe tersambung, status handshake, error Discord persis, waktu update berhasil terakhir, jumlah update digabung/dibuang, status elevasi RustCord vs proses Discord (`Discord.exe` / `DiscordPTB.exe` / `DiscordCanary.exe`), peringatan bila hak akses berbeda, serta tombol `Salin log Discord`.
- **Unduhan Lagu Offline (`Unduhan`):** Menambahkan manajer unduhan paralel (maks 2 unduhan simultan) dengan format asli tanpa transcode, penyematan tag & cover via `lofty`, dukungan jeda/lanjut/batal/coba ulang, halaman `Unduhan` di sidebar, pengaturan folder penyimpanan & prioritas pemutaran offline di `Pengaturan > Umum`, serta tombol unduh di hasil pencarian, playlist (`Unduh semua`), mini player, dan Fullscreen Player.
- **Nama Artis Dapat Diklik (`ArtistLink`) & Halaman Artis/Koleksi:** Menambahkan komponen `ArtistLink` (memisahkan multi-artis dengan tautan terpisah, garis bawah & kursor pointer saat hover) di seluruh pemutar, daftar putar, riwayat, pencarian, antrean, dan kartu Beranda, serta halaman profil Artis (hero + Lagu Teratas + shelf album/single/artis serupa + cache 15 menit + fallback pencarian/lokal) dan halaman Album/Playlist dengan navigasi Back/Forward.
- **Discord Rich Presence (`StatusDisplayType` & Cover Normalisasi):** Menetapkan Application ID bawaan `1585226156221669508`, menormalisasi URL cover `lh3.googleusercontent.com` / `i.ytimg.com` dengan fallback ke asset key `"rustcord"`, menampilkan info kualitas decoder nyata di `large_text`, dan menambahkan pemilih `"Tampilkan di status Discord"` (`Nama lagu` / `Nama artis` / `Nama aplikasi`) di `Pengaturan > Umum`.
- **Autoplay Deduplikasi & Variasi Artis:** Menambahkan deduplikasi berlapis (ID video + normalisasi judul/artis/durasi `<= 3s`), prioritas audio resmi, pembatasan maksimal 2 lagu berturut-turut per artis di 10 besar, rotasi familiar + discovery, serta fallback lokal saat radio gagal.
- **Contoh Profiler Heap `dhat-rs`:** Menambahkan `mem_baseline_dhat` dan `mem_optimized_dhat` (`--features dhat-heap`) serta fitur opsional `use-mimalloc` untuk evaluasi alokator.

### Fixed
- **Perbaikan Jendela Mini (Klik Pertama, Sudut/Garis Hitam, Seekbar/Durasi, & Lirik):**
  - Menambahkan subclass `mini_frameless_wndproc` di `crates/app/src/frameless_win.rs` (`WM_NCCALCSIZE` -> `0`, `WM_NCACTIVATE` -> `1`, `WM_MOUSEACTIVATE` -> `MA_ACTIVATE`, `SetWindowRgn` sudut membulat 16px per DPI) dan `background: transparent` di `MiniPlayerWindow.slint` untuk menghilangkan garis tipis atas dan sudut hitam pada jendela frameless.
  - Memindahkan drag jendela mini dari `PointerEventKind.down` ke `moved` setelah jarak `> 4 px` dan menjaga tombol baris atas selalu *hit-testable* dengan umpan balik tekan `0.96x`, sehingga klik pertama saat jendela tidak fokus langsung mengeksekusi tombol tanpa tertelan modal loop drag.
  - Menampilkan label durasi kanan secara permanen pada baris bawah seekbar, menghapus tombol duplikat mode kompak dari Jendela Mini, dan memastikan `active_lyric_text` langsung disalin saat membuka Jendela Mini serta tetap tampil di lebar sempit (`>= 350px`).
- **Perbaikan Restore/Minimize Jendela Utama, Cover Antrean & Auto-Scroll Lirik Fullscreen:** Menambahkan `SW_RESTORE` + `SetForegroundWindow` + `WM_MOUSEACTIVATE` saat memulihkan jendela utama dari minimize atau saat menutup Jendela Mini, memuat ulang cover lagu & antrean otomatis saat jendela utama dipulihkan, serta memicu `jump-to-active()` saat `FullscreenPlayerView` dibuka agar lirik langsung mengikuti baris aktif.
- **Discord Rich Presence Diagnostics, Realtime Coalescing & IPC Recovery:** Memisahkan error transport IPC (`failed to write` / `broken pipe`) dari penolakan protokol Discord, mengganti polling tidur 2 detik menjadi worker event-driven dengan sliding-window rate limiter (5 update / 20 detik + coalescing state terbaru), debounce seek 500 ms, filter tick drift posisi agar pemutaran normal tidak membanjiri IPC, heartbeat `PING` (`op=3`) berkala, backoff reconnect `2/5/10/20/30` detik, serta pembacaan balik frame respons `SET_ACTIVITY`.
- **Spasi Halaman & Section Konsisten:** Menambahkan token `space-page-top` (`24px`), `space-title-to-content` (`24px`), `space-section-title-to-list` (`16px`), dan `space-between-sections` (`32px`) di `tokens.slint` dan menerapkannya pada Beranda, `Terputar terakhir`, shelf horizontal, Koleksi/Perpustakaan, Riwayat, dan detail playlist.
- **Desain Ulang Playlist, Lagu yang Disukai & Grid Perpustakaan:** Menambahkan grid kartu playlist persegi (dengan kartu `"Buat playlist"` dan `"Lagu yang Disukai"` di urutan pertama), halaman detail playlist dengan tombol kembali chevron di atas hero header (~212px, cover 160px, total durasi, Putar semua, Acak, menu ⋮), tabel lagu 56px (`#`, Judul, Album, Ditambahkan, Durasi) dengan ikon hati `IconPaths` saat hover, pencarian/pengurutan dalam playlist, serta empty state dengan tombol `"Jelajahi"`.
- **Tombol `"Buka editor lengkap"`:** Memperbaiki callback dari popover `Efek Audio & Preset EQ` (mini player & Fullscreen) serta `open-equalizer` di panel samping agar menutup popover/Fullscreen, mengosongkan pencarian aktif, membuka `Pengaturan`, dan langsung memilih tab `Efek & EQ`.
- **Tooltip Sidebar & Penghapusan Ikon Antrean:** Menghapus ikon `Antrean` dari `IconSidebar` (Antrean tetap tersedia dari mini player, panel samping, dan Fullscreen), serta memindahkan tooltip sidebar ke layer overlay root `MainWindow` dengan delay `400ms` sehingga tidak ter-clip dan tidak tertutup konten atau panel samping.

### Changed
- **Optimasi Memori Audio & Streaming:**
  - Menghilangkan kloning `Vec<u8>` 1 MiB pada setiap panggilan `Read::read` di `ProgressiveHttpMediaSource`, menggantinya dengan pembacaan langsung dari jendela bergulir terbatas (maks 10 chunk = 10 MiB, eviksi chunk di belakang posisi putar lebih dulu) dan penghitung `STREAM_BUFFER_BYTES` yang dibersihkan saat `Drop`.
  - Menambahkan `DspProcessor::process_pcm_buffer_in_place` di `crates/audio-engine` sehingga pemrosesan DSP menggunakan ulang buffer `f32` tanpa alokasi/kloning per paket.
  - Mengubah ukuran ring buffer PCM di `PlaybackController` menjadi dinamis **350 ms** sesuai sample rate dan channel hasil negosiasi (bukan selalu 192.000 sampel) serta membersihkan `dsp_scratch` pada pergantian lagu / `Stop` / `NextTrack`.
- **Optimasi Cache Gambar, Riwayat, & Model Slint:**
  - Menambahkan batas ukuran byte **16 MiB** (`MAX_MEM_ARTWORK_BYTES`) dan eviksi LRU sejati pada `ArtworkCache` (sebelumnya hanya batas 64 entri tanpa batas byte).
  - Menambahkan `decode_artwork_rgba_max` agar cover didekode dan di-resize langsung sesuai ukuran tampilan (`128px` riwayat/antrean, `160px` shelf/kolase, `226px` pencarian, `340px` kartu), bukan selalu `1200x1200`, serta cache LRU decoded terbatas **48 MiB / 96 entri**.
  - Membatasi `autoplay_queue` maksimal **50 item**, `autoplay_cache` maksimal **5 entri**, dan paginasi `list_play_history` menjadi **50 item** (`HISTORY_PAGE_SIZE = 50`).
  - Menggunakan `replace_vec_model` (`VecModel::set_vec`) untuk memperbarui model Slint secara in-place dan menambahkan `trim_process_working_set` via `SetProcessWorkingSetSizeEx`.

## [0.1.6] - 2026-12-22

### Added
- **Pengaturan Kinerja & Hemat Daya (`Pengaturan > Umum > Kinerja & Hemat Daya`):** Opsi `Mode hemat daya`, `Kurangi animasi`, `Hemat daya otomatis saat baterai` (deteksi status baterai Windows via `GetSystemPowerStatus`), serta pemilih `Renderer UI` (`Auto`, `FemtoVG (GPU)`, `Skia`, `Software (CPU)`).

### Changed
- **Optimasi GPU/CPU Idle & Pemutaran:**
  - Memisahkan animasi transisi 60 FPS (`UI_MOTION.timer`) dari kondisi pemutaran biasa sehingga timer animasi berhenti (`0 FPS`) saat UI diam; pembaruan progress dipindahkan ke timer `250 ms` (4 Hz) dengan ambang perubahan `>= 0.0015`.
  - Menambahkan `compare-before-set` pada `sync_playback_to_ui` (`track_title`, `track_subtitle`, `playback_status`, `is_playing`, `elapsed_text`, `duration_text`, `progress`) serta pada seluruh setter properti `UI_MOTION` agar tidak memicu invalidasi Slint berulang.
  - Membatasi pembaruan `ThemeTokens.eq_bar_phase` hanya ketika tab `Antrean` terlihat, jendela fokus, dan mode hemat daya tidak aktif; membatasi `lyric_sync_timer` (`125 ms`) hanya saat memutar, lirik terlihat, dan jendela tidak diminimalkan/tersembunyi.
  - Menghentikan pembaruan UI ketika jendela diminimalkan atau tersembunyi (audio, SMTC, dan Discord RPC tetap berjalan).
  - Menghapus `drop-shadow-blur` pada tombol kecil dan kartu (`ActionButton`, `SpotifyQuickCard`, `SpotifyShelfCard`, `NowPlayingDockButton`) serta menonaktifkan shadow panel dan ambient cover saat `power-saver-mode` aktif.

## [0.1.5] - 2026-12-22

### Added
- **Gaya `"IEM Bass Kuat"` & Preset EQ `"V-Shape Jinakkan"`:** Gaya khusus IEM bass-heavy (low-shelf `-2.0` s/d `-3.0 dB` di bawah 150 Hz, presence vokal `+1.5 dB` di 2.8 kHz, air `+1.0 dB` di 11 kHz, Widener ringan, Crossfeed Ringan, dengan makeup gain otomatis) serta preset EQ 10-band **"V-Shape Jinakkan"**.
- **Indikator Level LUFS Real-Time (`Level vs asli: +X.X LU`):** Menampilkan selisih loudness terukur terhadap sinyal asli langsung pada popover Efek Audio & Preset EQ.

### Fixed
- **Gap Kosong di Panel Antrean (`QueueListView`):** Mengganti kondisi `visible` pada item `0px` menjadi render kondisional `if qitem.is-current` / `if !qitem.is-current` sehingga item tersembunyi tidak lagi menyisakan jarak `6px * N` di antara `"Sedang diputar"` dan `"Berikutnya"`; jarak antar bagian diseragamkan `16px`.
- **Enhanced Audio Tidak Lagi Menurunkan Volume:** Menghapus pemotongan preamp teoretis sebelum rantai efek, mengganti Bass Enhancer agar hanya menambahkan harmonik di atas crossover 130 Hz (tanpa energi sub-bass berlebih), menambahkan **K-weighted LUFS short-term (~3s) makeup gain** dengan batas true-peak `-1.0 dBFS`, serta meningkatkan `PeakLimiter` dengan **lookahead 5 ms**, attack `1.5 ms`, dan release `80–150 ms` program-dependent pada ceiling `-1.0 dBFS`.

## [0.1.4] - 2026-12-22

### Fixed
- **Persistensi Login & Migrasi Data Terpadu:** Menyatukan seluruh data pengguna (`settings.toml`, `library.db`, `youtube_session.dpapi`, `lyrics_cache`, `cache`) ke `%APPDATA%\RustCord` dan data WebView2 ke `%LOCALAPPDATA%\RustCord\webview2` dengan migrasi otomatis non-destruktif dari `%APPDATA%\BitChord` (`data_version = 1`), fallback entropy DPAPI tanpa menghapus file sesi, refresh cookie rotasi otomatis saat start/keepalive/401 pertama, serta pembaruan `rustcord.iss` agar mengarah ke `{userappdata}\RustCord`.
- **Klik di Luar Tombol Tidak Memicu Pemutaran:** Menambahkan `TouchArea` penelan klik pada latar `SidePanel` dan `FullscreenPlayerView`, memisahkan area klik konten (`RecentsGridCell`, `QueueListView`) dari padding luar serta tombol aksi (`⋮`, `×`, naik/turun), dan menerapkan single-click sorot / double-click (atau ikon play di cover) untuk memutar di Antrean.
- **Konsolidasi EQ & Enhanced Audio:** Menghapus kartu duplikat `Ekualiser Parametrik`, `Enhanced Audio`, dan `Preset Ekualiser` dari `Pengaturan > Audio` sehingga `Pengaturan > Audio` berfokus pada perangkat output, WASAPI Eksklusif, dan Autoplay; menambahkan tombol **"Buka editor lengkap"** di popover Efek Audio & Preset EQ.
- **Teks Keluar Jalur:** Menambahkan `min-width: 0px` dan `wrap: word-wrap` pada `SettingActionRow` dan kartu Perangkat Output agar teks panjang (termasuk deskripsi WASAPI Eksklusif dan nama perangkat audio panjang) membungkus rapi tanpa meluber keluar kartu.
- **Cover Album di Terputar Terakhir, Riwayat, Antrean & Playlist:** Menyambungkan `ArtworkPipeline` (cache LRU + disk, dekode thread pool, dan fallback thumbnail YouTube `hqdefault.jpg`) ke `sync_history_to_ui`, `sync_queue_to_ui`, `sync_playlist_detail_to_ui`, dan `sync_user_playlists_to_ui` (kolase 4 cover).
- **Drag-to-Scroll Shelf Horizontal:** Mengaktifkan geser horizontal klik-tahan-seret (tombol kiri/kanan mouse) pada `SpotifyHorizontalShelf` dengan kunci sumbu 8px, ambang klik vs drag 5px, kursor menggenggam, dan momentum halus 400ms.

### Changed
- **Desain Ulang Daftar Antrean (`QueueListView`):** Komponen bersama untuk SidePanel dan Fullscreen Player dengan tiga bagian rapi (`Sedang diputar`, `Berikutnya`, `Autoplay · Mirip dengan ...`), baris `56px` berkontras tinggi tanpa sorotan merah penuh, cover `40px` dengan indikator equalizer 3-bar di atas cover saat aktif, switch toggle gaya iOS untuk Autoplay, tombol ikon Segarkan, serta empty state dan error sesi berakhir dengan tombol `Hubungkan ulang`.

## [0.1.3] - 2026-12-22

### Added
- **Riwayat Putar Lokal & Terputar Terakhir:** Pencatatan otomatis ke SQLite (`play_history_entries`) setelah lagu diputar `>= 30 detik` atau `>= 50%` durasi (deduplikasi 30 menit), dikelompokkan per hari (`Hari ini`, `Kemarin`, tanggal), `Putar semua`, hapus per item, dan hapus semua dengan konfirmasi.
- **Lagu yang Disukai & Playlist Pengguna Lokal:** Tabel `liked_tracks` dan `user_playlists` / `user_playlist_items` di SQLite; playlist sistem **"Lagu yang Disukai"** dengan ekspor JSON, buat/ganti nama/hapus playlist, kolase 4 cover, menu `⋮` untuk tambah ke playlist / antrean / putar berikutnya, pencegahan duplikat, dan atur ulang urutan.
- **Identitas Akun Google:** Pengambilan profil via `account/account_menu` (nama asli, email di Pengaturan > Akun saja, avatar), pintasan avatar `24px` di header, dan status `"Belum masuk"` jika belum login.

### Fixed
- **Search Awal Kosong:** Menghapus pemanggilan pencarian otomatis `last_search_query` saat membuka halaman Search sehingga kolom pencarian tetap kosong sampai pengguna mengetik/memilih riwayat.
- **Halaman Radio Dihapus:** Menghapus ikon dan rute halaman Radio dari sidebar & navigasi (autoplay/radio di Antrean tetap dipertahankan).
- **Perpindahan Halaman:** Mengukur dan mencatat waktu `nav_click -> frame_ms` serta menjaga state Beranda di memori.

## [0.1.2] - 2026-12-22

### Added
- **Enhanced Audio Mode (`Pengaturan > Audio` & Quick Popover):** Sakelar tunggal dengan slider Intensitas (0–100%), 4 gaya cepat (`Natural`, `Hangat`, `Jernih`, `Bertenaga`), bagian `Lanjutan` (Bass Enhancer LR4 <120 Hz, Clarity Exciter + De-esser 5–9 kHz, Stereo Widener dengan HPF Side 150 Hz, Crossfeed Headphone 0.3 ms / 700 Hz, Dynamic Loudness ISO 226), tombol A/B level-matched (±0.5 LU, crossfade 30 ms), smoothing parameter 35 ms, dan kunci eksklusif dengan mode Bit-perfect.
- **16 Preset EQ 10-Band:** `Flat`, `Bass Halus`, `Bass Kuat`, `Pengurang Bass`, `Vokal`, `Pop`, `Rock`, `Hip-Hop / R&B`, `Elektronik / EDM`, `Akustik`, `Jazz`, `Klasik`, `Treble Halus`, `Malam / Volume Rendah`, `Podcast / Suara`, dan `Kustom`, plus tombol **"Konversi ke Parametrik"** dan opsi **"Terapkan otomatis berdasarkan genre"**.
- **Quick Audio Popover:** Akses cepat sakelar Enhanced, gaya, tombol A/B, dan preset EQ langsung dari Mini Player (`Efek`) dan Fullscreen Player (`Efek & EQ`).

## [0.1.1] - 2026-12-22

### Added
- **Rotating Diagnostic Logs:** Log aplikasi otomatis tersimpan ke `%LOCALAPPDATA%\RustCord\logs\rustcord.log` (rotasi maks 5 MB, hingga 3 arsip) dengan tombol **"Buka folder log"** di Pengaturan > Umum.
- **Fullscreen Player Queue & Volume:** Mode tab `Lirik | Antrean` di kolom kanan Fullscreen Player (crossfade 200ms, drawer overlay pada `<1000px`), serta slider volume horizontal `120px` (mute/unmute, scroll 2%, kunci otomatis saat mode Bit-perfect).
- **Discord Application ID Setting:** Input `Discord Application ID` di Pengaturan > Umum untuk konfigurasi App ID langsung tanpa edit file manual.
- **Bit-Perfect & Audio Output Tuning:** MMCSS `"Pro Audio"` pada thread WASAPI Exclusive, `ResamplerPreset` (`Fast`/`Balanced`/`High`), `BufferPreset`, status Bit-perfect sadar-codec (`LossySource` untuk Opus/AAC vs `PossibleUnverified` untuk lossless), dan self-test checksum 24-bit internal.

### Fixed
- **Discord Rich Presence:** Validasi App ID (menolak placeholder), normalisasi panjang teks minimal 2 karakter & URL `https://`, staged payload fallback agar Discord tidak menolak aktivitas secara diam-diam, dan logging error IPC lengkap.
- **Google Login Auto-Refresh:** Menghapus cache feed/autoplay lama dan memuat ulang Beranda secara otomatis setelah sesi login WebView2 tersimpan, disertai toast `"Berhasil terhubung"`.
- **Lyrics Auto-Sync:** Menambahkan timer sinkronisasi `80ms` independen dan membaca posisi playback aktual saat lirik datang terlambat, plus unit test regresi.

## [0.1.0] - 2026-12-22

### Added
- **Native Rust + Slint 1.19 Desktop UI:** Frameless macOS-style 36px custom title bar (`no-frame: true`), traffic-light window controls, Win32 native drag/resize/Aero Snap, Windows 11 rounded corners, and `#000000 → #4C0909` liquid glass theme.
- **BitChord-Inspired Home & Navigation:** `Terputar terakhir` responsive 4×4 grid, `150px` horizontal shelves with draggable sliders, shared equal-width `SegmentedTabBar`, dedicated Search page with persistent SQLite history, and Mini-Player window.
- **Audio Engine & Output:** `Symphonia 0.6.1` + `symphonia-opus` decoding (FLAC up to 24-bit/192 kHz, WAV, MP3, AAC/M4A, Ogg Vorbis, WebM/Opus), 10-band Graphic/Parametric EQ, AutoEQ import, CPAL Shared, and Windows WASAPI Exclusive mode.
- **Sources & Integrations:** BitChord 3-endpoint JSON Addon client, YouTube Music Innertube (`WEB_REMIX`), on-demand Windows WebView2 Google sign-in (DPAPI), HTTP/HTTPS/SOCKS5 `ProxyRouter`, Windows SMTC (`souvlaki`), Discord Rich Presence, and Last.fm / ListenBrainz scrobbling.
- **Multi-Provider Lyrics:** LRCLIB, YouTube Music, Lyrics.ovh, and local `.lrc` with monotonic `Instant`-backed sync, binary search + hysteresis, `16px` top/bottom padding → 50% vertical auto-centering, and `"Ikuti lirik"` follow guard.
- **Packaging:** Windows per-user Inno Setup installer (`RustCord-Setup-0.1.0.exe`), portable ZIP (`RustCord-0.1.0-portable.zip`), and SHA256 `checksums.txt`.

### Known Limitations
- **Unsigned Binaries:** `.exe` files are not digitally signed; Windows SmartScreen may display a warning — choose **"More info"** → **"Run anyway"**.
- Hardware bit-perfect output on external DACs and multi-monitor / 150% DPI setups have not been physically verified in this release.
- YouTube Music BotGuard/SABR and closed third-party Addon attestation servers remain incomplete.

### Release Notes Template
```markdown
## RustCord vX.Y.Z

### Fitur Utama
- ...

### Perbaikan
- ...

### Keterbatasan yang Diketahui
- File `.exe` belum bertanda tangan digital; jika Windows SmartScreen muncul, pilih **"More info"** lalu **"Run anyway"**.

### Cara Instal
- **Installer:** Unduh `RustCord-Setup-X.Y.Z.exe` (instalasi per-pengguna, tanpa admin).
- **Portable:** Unduh `RustCord-X.Y.Z-portable.zip`, ekstrak, lalu jalankan `rustcord.exe` (data pengguna tersimpan di `%APPDATA%\BitChord`).
```
