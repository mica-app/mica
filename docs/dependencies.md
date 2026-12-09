# Dependencies

Why each direct dependency is here (technical plan §11). Add a line with every new one.

| Crate | Used by | Why |
| --- | --- | --- |
| tokio | mica-core, mica-yt (dev) | The one runtime (§3); `watch` channels for settings changes |
| reqwest (native-tls, http2, gzip) | mica-core, mica-yt | HTTP over the system TLS stack (§3 TLS backend) |
| serde, serde_json | all | Innertube JSON, settings values, the export format |
| thiserror | all | Typed errors |
| percent-encoding | mica-yt | Decoding `visitorData` |
| rusqlite (bundled) | mica-store | SQLite with FTS5; `bundled` pins the SQLite version for now (§5) |
| sha2 | mica-store | `http_cache` keys (SHA-256 of the URL) |
| uuid (v7) | mica-store | Playlist ids are UUIDv7 text (§5) |
| base16 schemes (tinted-theming/schemes, MIT) | mica-core (data) | Community colour themes in the theme gallery, vendored in `third_party/base16-schemes/` and filtered at build time |
