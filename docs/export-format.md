# Mica export format, version 1

A Mica export is one UTF-8 JSON file holding everything the user owns: subscriptions, playlists, Watch later, history, playback progress, blocked channels, hidden videos, settings and rebound shortcuts. Settings → Advanced → "Export everything" writes it, and Mica also keeps an automatic weekly copy (technical plan §5). Code: `crates/mica-store/src/export.rs`.

Not included: the YouTube visitor id (an identifier, not a preference), caches (`video`, `channel` metadata beyond what a record needs, `http_cache`, `feed_item`) and the error log.

## Top level

| Field | Type | Notes |
| --- | --- | --- |
| `format` | string | Always `"mica-export"`. Anything else is refused: "This is not a Mica export file". |
| `version` | integer | `1`. A higher number is refused: "This file is from a newer Mica". |
| `exported_at` | integer | Unix milliseconds. |
| `app_version` | string | The Mica version that wrote the file. |
| `subscriptions` | array of subscription | |
| `playlists` | array of playlist | Every local playlist except Watch later. |
| `watch_later` | array of item | |
| `history` | array of history entry | |
| `progress` | array of progress | |
| `blocked_channels` | array of blocked channel | |
| `hidden_videos` | array of hidden video | |
| `settings` | object | Setting key → JSON value, e.g. `"theme": "paper"`. Keys are listed in `mica_core::settings::ALL_KEYS`. |
| `shortcuts` | object | Command id → array of key chords, e.g. `"go.home": ["cmd+1"]`. Only rebinds. |

Every array may be missing; it reads as empty. Unknown fields are ignored, so a version-1 reader accepts files with fields added later in version 1.

## Records

Every record has `updated_at` (unix ms) and `deleted` (boolean tombstone). Deleted records are exported too, so a removal reaches other Macs (and, from 1.1, CloudKit sync).

- **subscription:** `channel_id` (YouTube `UC…` id), `title`, `handle` (or null), `avatar_url` (or null), `added_at`, `source` (`takeout`, `opml`, `freetube`, `newpipe`, `manual`, `mica`).
- **playlist:** `id` (UUIDv7 text), `title`, `created_at`, `items` (array of item).
- **item:** `video_id`, `title`, `channel_id`, `channel_title`, `position` (a real number; items sort by it, and a move takes the midpoint of its neighbours), `added_at`.
- **history entry:** `video_id`, `title`, `channel`, `watched_at`, `seconds_watched`. A video id plus `watched_at` identifies an entry across devices.
- **progress:** `video_id`, `position_s`, `duration_s` (or null), `finished`.
- **blocked channel:** `channel_id`, `title`, `added_at`.
- **hidden video:** `video_id`, `reason` (`not_interested`), `added_at`.

## Importing

Import merges in one transaction. A record replaces the local one only when its `updated_at` is newer, so importing an old file never undoes newer local changes, and importing the same file twice changes nothing. Settings and shortcuts have no per-key time in the file, so the file's `exported_at` is used for them.

## Example

```json
{
  "format": "mica-export",
  "version": 1,
  "exported_at": 1796600000000,
  "app_version": "0.1.0",
  "subscriptions": [
    {"channel_id": "UCsBjURrPoezykLs9EqgamOA", "title": "Fireship", "handle": "@Fireship",
     "avatar_url": null, "added_at": 1796500000000, "source": "takeout",
     "updated_at": 1796500000000, "deleted": false}
  ],
  "watch_later": [
    {"video_id": "dQw4w9WgXcQ", "title": "Never Gonna Give You Up", "channel_id": null,
     "channel_title": "Rick Astley", "position": 1.0, "added_at": 1796550000000,
     "updated_at": 1796550000000, "deleted": false}
  ],
  "settings": {"theme": "paper", "accent": "highlighter"}
}
```
