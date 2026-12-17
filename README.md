# Mercek

NTFS için açık kaynak (MIT), anlık dosya arama. İlk indeks `FSCTL_ENUM_USN_DATA` ile MFT'den okunur, değişiklikler USN günlüğünden izlenir.

## Derleme (Windows, Rust + MSVC)

    cargo build --release

`target\release\mercek.exe` yönetici izni ister (ham birim erişimi için). USN günlüğü kapalı olan NTFS sürücüde günlüğü açar.

## Arama

- `rapor 2026`: iki terim de geçmeli
- `!yedek`: hariç tut
- `*.rs`, `foto??.jpg`: joker
- `Projeler\ main`: `\` varsa tam yolda arar
- Esc veya Ctrl+F: arama kutusu

## Ayrıca

- Türkçe harfe duyarsız arama: `ozet`, `Özet` dosyasını bulur.
- Ok tuşlarıyla gezinme, Enter ile açma.
- Boyut ve tarih MFT kayıtlarından okunur; dört sütuna göre sıralanır.
- İndeks `%LOCALAPPDATA%\Mercek` altında saklanır, açılışta USN günlüğüyle güncellenir.
- Ctrl+Alt+Boşluk pencereyi öne getirir.

## Henüz yok

- Yetkisiz arayüz için ayrı Windows servisi
- Sistem tepsisi simgesi
- Otomatik testler

## Search syntax / Arama sözdizimi

`a b` AND, `a | b` OR, `!a` NOT, `"exact phrase"`, `*.rs`, `ext:jpg;png`, `size:>10mb`, `size:1mb..5mb`,
`dm:today` (yesterday, week, month, year), `dm:>2026-01-01`, `file:`, `folder:`

Languages: copy the `lang` folder next to `mercek.exe`. To add one, copy an `.ini` file and translate the values.
