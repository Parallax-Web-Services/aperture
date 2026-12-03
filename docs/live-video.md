# First-party live video

Aperture will manage live video channels and serve playback as a first-party service. The initial profile covers RTMP and RTMPS for publishers and HLS over HTTPS for viewers. OBS supports RTMP and RTMPS ingest, and HLS carries playlists and media segments over ordinary HTTP connections. [OBS ingest documentation](https://github.com/obsproject/obs-studio/wiki/Service-Submission-Guidelines) · [Apple HLS documentation](https://developer.apple.com/documentation/http-live-streaming)

## Service boundary

```mermaid
flowchart LR
    Encoder["OBS or FFmpeg"] -->|"RTMP or RTMPS"| Ingest["Publisher listener"]
    Ingest --> Worker["Channel media sandbox"]
    Worker -->|"Private HLS origin"| Gateway["Aperture HTTPS"]
    Gateway -->|"HLS playlists and segments"| Player["Viewer"]
```

- Aperture owns channel identity, publishing credentials, playback policy, routing, and lifecycle. Publishing credentials authorize a specific tenant and channel. Active sessions are subject to expiry and revocation.
- Use a dedicated TCP ingest listener for RTMP and RTMPS. Use RTMPS for network-facing publishers. Include cleartext RTMP in the trusted local fixture.
- Run the media pipeline in a sandbox with its own network, process, CPU, memory, and storage limits. Give the worker channel-scoped access to the private media origin. Keep codec processing and packaging out of the shared web process.
- Serve playlists and completed media segments through the HTTPS gateway using the same authorization and transport path as other site delivery. Bound the live playlist window and retained media. Publish complete segments before referencing them in a playlist, and namespace a replacement publisher's output so it cannot overwrite the preceding session.

## First executable slice

Publish one H.264/AAC channel from a pinned FFmpeg fixture and package it into a single-rendition live HLS stream. Verify OBS publication after the fixture is repeatable. Use the [FFmpeg RTMP and RTMPS protocol documentation](https://ffmpeg.org/ffmpeg-protocols.html#rtmp) and the [HLS muxer documentation](https://ffmpeg.org/ffmpeg-formats.html#hls-2) to select and pin the media backend.

1. Create a channel, issue a short-lived publisher credential, and start its sandbox. Verify that an invalid credential and a publisher for a different channel are rejected.
2. Publish the same fixture over local RTMP and trusted RTMPS. Fetch the playlist and every referenced segment over HTTPS and play the stream through a pinned HLS client. Verify HTTP/2 and HTTP/3 playback requests.
3. Disconnect the publisher and reconnect. Verify the playlist remains valid, previously announced segments remain available for the playback window, and a timed-out publisher cannot continue updating the new session.
4. Reach a configured bitrate, session, or retention limit. Verify resource use stays within the channel budget and another channel remains playable.

Adaptive renditions, recordings, low-latency HLS, and multi-host media failover follow the first live-channel fixture. Live ingest, packaging, and playback are planned in this repository.
