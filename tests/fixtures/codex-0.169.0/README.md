# codex 0.169.0 app-server: usage across two threads

`subthread-usage.jsonl` holds every `thread/tokenUsage/updated` frame of one live `marion run codex`
turn (2026-11, ChatGPT login), trimmed to the usage fields. Partway through the turn codex started a
second thread of its own (`turn/started` with the first turn's `rootTurnId`), and the two threads'
running totals arrive interleaved: the main thread's `total` climbs to 289,902 while the second
thread's climbs to 97,895, each frame's `last` being that one response.

A reader that takes the latest frame as the session's whole total sees its figure fall and rise
again; the budget once summed those rises and stopped this run at 575,762.
