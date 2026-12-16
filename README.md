<p align="center">
  <img src="logo.svg" alt="Mercek logo" width="128">
</p>

<h1 align="center">Lens</h1>

<p align="center">
  Instant file search for Windows. Open source, written in Rust.
</p>

Lens, indexes file names directly from NTFS records, without walking your drives folder by folder, and lists results as you type. It aims to be an open-source alternative to [Everything](https://www.voidtools.com/).

## Features

- **Fast indexing:** The initial scan reads the MFT using `FSCTL_ENUM_USN_DATA`.
- **Live updates:** File changes are tracked through the USN journal.
- **Flexible search:** Wildcards, exclusions, full-path matching and regex.
- **Simple interface:** Light and dark themes, configurable columns and a context menu. The interface is currently in Turkish.

## Build

Requires Windows, [Rust](https://rustup.rs/) and the MSVC build tools.

```sh
cargo build --release
```

The executable is created in `target\release`.

> [!NOTE]
> Administrator rights are required for raw volume access. On NTFS drives where the USN journal is disabled, Mercek enables it. Files opened from the results are launched through Explorer, without administrator rights.

## Search syntax

| Query | Meaning |
| --- | --- |
| `report 2026` | Both terms must match |
| `report !backup` | Exclude matches containing `backup` |
| `*.rs`, `photo??.jpg` | Wildcards |
| `Projects\ main` | A query containing `\` searches the full path |

Press `Esc` or `Ctrl+F` to focus the search box. Regex, case sensitivity and full-path matching can be toggled from the toolbar.

## Roadmap

- [ ] Raw `$MFT` parsing and sorting by size and date
- [ ] Saving the index to disk
- [ ] A separate service so the interface can run without administrator rights
- [ ] System tray icon and global hotkey

## License

[MIT](LICENSE)
