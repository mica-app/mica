# Customization catalogue

Owner requirement (2026-12-08): maximum customization of look, layout and behaviour, for anyone. This lists every control in `design/mica.html` (Customize drawer, the 8 Settings panes, home sections, "Everything in Mica" and its Show me links), PRODUCT.md and plan §10, then adds what a demanding person expects. Organization follows plan §21: five homes, quiet defaults, a Settings group shows at most 7 rows before "Show more", the Customize drawer holds the 10 things people change most, everything else lives in Settings and is found by Settings search and ⌘K.

Column "Works": **now** = can act in the current build; **playback** / **downloads** = saved and dimmed with "Arrives with playback/downloads"; **soon** = saved, dimmed "Arrives soon" (needs UI work not yet done). Source: **P** = in the prototype, **N** = not in the prototype, added.

## Customize drawer (the 10 most changed; each is also a Settings row)

| id | Control | Default | Changes | Works | Src |
|---|---|---|---|---|---|
| theme | choice Cinema, Paper, Classic | Cinema | palette | now | P |
| appearance | choice System, Light, Dark | Dark | light or dark | now | P |
| accent | choice of 6 presets + custom | Amber | accent colour | now | P |
| app_icon | choice of 6 | Reel-less | Dock icon | now | P |
| density | choice Compact, Regular, Roomy | Regular | gaps between rows | now | P |
| videos_per_row | stepper 2 to 6 | 3 | grid columns | now | P |
| text_size | stepper 12 to 18 | 14 | all text | now | P |
| font | choice Inter, System | Inter | typeface | now | P |
| shorts_on_home | choice Show, Fewer, Hide | Show | Shorts row on Home | now | P |
| layout_preset | choice Lean back, Browse, Focus | Browse | sets a group of the settings below | now | P |

Plus buttons: More settings, Export my look.

## Settings > General (8)

| id | Control | Default | Changes | Works | Src |
|---|---|---|---|---|---|
| launch_animation | choice Off, Quick, Cinematic | Quick | start animation | now | P |
| replay_intro | button | n/a | reopens the first-run setup | now | P |
| open_on | choice Home, Subscriptions, Watch later, Last screen | Home | start screen | now | P |
| click_action | choice Open its page, Play it, Add to queue | Open its page | single click on a card | soon | P |
| region | choice | Same as Mac | YouTube content region | now | P |
| language | choice | Same as Mac | YouTube UI language | soon | N |
| menu_bar_item | toggle | off | menu bar controls | soon | P |
| link_open | choice Mica, Default browser | Mica | where watch links open | soon | N |

Updates group (auto-update, beta, check now) belongs to the updater track; **soon**.

## Settings > Layout (new pane section inside Appearance; 7 + Show more)

| id | Control | Default | Changes | Works | Src |
|---|---|---|---|---|---|
| layout_preset | see drawer | Browse | bundle of the rows below | now | P |
| card_size | choice Small, Medium, Large | Medium | thumbnail size inside a column | soon | N |
| title_lines | stepper 1 to 3 | 2 | title lines on cards | soon | N |
| show_avatar | toggle | on | channel avatar on cards | soon | N |
| show_views | toggle | on | view count on cards | soon | N |
| show_age | toggle | on | upload age on cards | soon | N |
| show_duration | toggle | on | duration badge | soon | N |
| show_progress | toggle | on | progress bar on watched cards | soon | N |
| thumb_radius | stepper 0 to 20 | 12 | thumbnail corner radius | soon | N |
| list_view | toggle grid or list | grid | grid or list for video screens | soon | N |
| hide_watched | toggle | off | hide watched videos in feeds | soon | N |
| home_continue | toggle | on | Continue watching row | now | P |
| home_subscriptions | toggle | on | Subscriptions section | now | P |
| home_topics | toggle | on | topic rows | now | P |
| home_shorts | choice Show, Fewer, Hide | Show | Shorts row | now | P |
| home_order | list reorder | Continue, Subs, Topics, Shorts | section order | soon | P |
| chips_bar | toggle | on | category chips on Home | soon | N |

## Settings > Sidebar (inside Appearance)

| id | Control | Default | Changes | Works | Src |
|---|---|---|---|---|---|
| sidebar_items | list show or hide per item | all on | which destinations show | soon | P |
| sidebar_order | list reorder | default order | destination order | soon | P |
| sidebar_pinned_channels | list | none | channels pinned in the sidebar | soon | N |
| sidebar_rail | toggle | off | 72 pt rail instead of full | now | P |
| sidebar_width | stepper 200 to 300 | 240 | full width | soon | N |
| sidebar_badges | toggle | on | new-video dots and counts | soon | P |
| sidebar_more_count | stepper 3 to 12 | 6 | "Show N more" threshold | soon | P |
| memory_meter | toggle | on | meter in the footer | now | P |

## Settings > Appearance (look)

| id | Control | Default | Changes | Works | Src |
|---|---|---|---|---|---|
| theme, appearance, accent | see drawer | | | now | P |
| accent_custom | colour picker limited to allowed hues, always 4.5:1 | none | custom accent | soon | N |
| contrast_boost | toggle | off | stronger text and line colours | soon | N |
| motion | choice Follow system, Reduced | Follow system | animations | now | N |
| transparency | choice Follow system, Reduced | Follow system | blurred surfaces | soon | N |
| window_background | choice Solid, Soft | Solid | window backdrop | soon | N |
| toolbar_downloads | toggle | on | Downloads button in the top bar | soon | N |
| toolbar_customize | toggle | on | Customize button in the top bar | soon | N |
| font, text_size, density, videos_per_row, app_icon | see drawer | | | now | P |

## Settings > Playback (all **playback**)

| id | Control | Default | Changes | Src |
|---|---|---|---|---|
| default_quality | choice Auto, 1080p, 720p, 480p | Auto | first picture size | P |
| smart_quality | toggle | on | lower quality on battery | P |
| autoplay | toggle | on | autoplay next | P |
| resume_playback | toggle | on | resume position | P |
| default_speed | choice 0.75x to 2x | 1x | speed | P |
| speed_per_channel | toggle | on | remember speed per channel | P |
| original_audio | toggle | on | skip AI dubs | P |
| captions_default | toggle | off | captions on | P |
| background_play | toggle | on | keep playing when hidden | P |
| stable_volume | toggle | on | even loudness | N |
| hold_space_2x | toggle | on | hold Space for 2x | N |
| skip_seconds | choice 5, 10, 15, 30 | 10 | skip length | N |
| sleep_default | choice Off, 15, 30, 60 min | Off | default sleep timer | P |
| pip_auto | toggle | off | picture in picture on leaving | N |

## Settings > Downloads (all **downloads**)

| id | Control | Default | Changes | Src |
|---|---|---|---|---|
| download_folder | button | Movies/Mica | save location | P |
| download_format | choice MP4, M4A | MP4 | file format | P |
| download_quality | choice | 1080p | quality | P |
| download_audio_only | toggle | off | sound only | P |
| storage_limit | choice 10, 20, 50 GB, none | 20 GB | cap | P |
| embed_metadata | toggle | on | title, channel, thumbnail in the file | P |
| embed_chapters | toggle | on | chapters | P |
| embed_subtitles | toggle | on | subtitles | P |
| wifi_only | toggle | off | skip metered networks | N |

## Settings > Add-ons

| id | Control | Default | Changes | Works | Src |
|---|---|---|---|---|---|
| addon_sponsorblock | toggle | on | skip sponsors | playback | P |
| sponsor_categories | 6 choices Skip, Ask, Mute, Ignore | per prototype | per category action | playback | P |
| addon_dislikes | toggle | off | dislike estimates | now | P |
| addon_dearrow | toggle | off | community titles | now | P |
| focus_mode | toggle | off | hide suggestions, Up next, comments | now | P |
| blocked_channels | list | empty | hidden channels and words | now | P |

## Settings > Privacy

| id | Control | Default | Changes | Works | Src |
|---|---|---|---|---|---|
| search_suggestions_online | toggle | off | send typing to YouTube | now | P |
| history_paused | toggle | off | stop recording watch history | now | P |
| search_history_paused | toggle | off | stop recording searches | now | P |
| private_session | toggle | off | remember nothing until off | soon | P |
| history_retention | choice Forever, 1 year, 90 days, 30 days | Forever | auto delete old history | soon | N |
| search_retention | choice same | Forever | auto delete old searches | soon | N |
| clear_history | button, confirm | n/a | delete watch history | now | P |
| clear_searches | button, confirm | n/a | delete searches | now | P |
| connection toggles | per service | per prototype | which services Mica contacts | now | P |
| crash_reports | toggle | off | send reports | soon | P |
| confirm_destructive | toggle | on | ask before clearing data | now | N |

## Settings > Shortcuts

| id | Control | Default | Changes | Works | Src |
|---|---|---|---|---|---|
| shortcut:<command> | key capture per command, conflicts refused | registry default | key for a command | now | P |
| shortcuts_reset | button | n/a | back to defaults | now | N |
| shortcuts_search | search field | n/a | find a command | now | N |

## Settings > Advanced

| id | Control | Default | Changes | Works | Src |
|---|---|---|---|---|---|
| try_other_ways | toggle | on | automatic fallback | soon | P |
| error_log | button | n/a | show the log | soon | P |
| export_everything | button | n/a | export data | now | P |
| export_look | button | n/a | export only the look and layout | now | N |
| import_look | button | n/a | import a look file | now | N |
| reset_look | button, confirm | n/a | back to defaults | now | N |
| clear_cache | button with size | n/a | delete cache | now | P |
| notifications_bell | toggle | off | new-upload notifications | soon | N |
| notification_sound | toggle | off | sound for them | soon | N |

## Where each lives (plan §21 audit)

Sidebar: destinations. Player menu: speed, quality, captions, audio, sleep, loop. Settings: everything above. ⌘K: every command and every Settings row ("Settings: Videos per row"). Right-click: card actions. Settings groups show 7 rows, the rest behind "Show more".

Counts: drawer 10, General 8, Layout 17, Sidebar 8, Look 14, Playback 14, Downloads 9, Add-ons 6, Privacy 11, Shortcuts 3 (plus one per command), Advanced 9: about 100 rows.
