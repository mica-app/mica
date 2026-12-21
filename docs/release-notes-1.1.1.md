# Mica 1.1.1

## Fixed
- **Downloads no longer fail on slower connections.** Each request had a 15-second limit for the whole transfer, so a download stopped with "Download failed" whenever the line was busy or slow. Mica now only gives up when a connection goes silent, so slow downloads finish.
