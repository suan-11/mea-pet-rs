# MeaPet PC (Rust Rewrite)

The default desktop is a plain gray square generated in Rust. The portable build contains no character images, Live2D models or Cubism library. A user-installed appearance profile activates immediately. The **任务** panel searches local skills, verifies proposed workflows in a separate process and requires confirmation before installation. See the [task guide](docs/harness-install.zh-CN.md) and [architecture and testing notes](docs/harness-connectors.zh-CN.md).

[Windows 独立版、Rust 开发和原生语音验收指南](docs/development.zh-CN.md) · [本机结果与待验收项](docs/native-verification.zh-CN.md)

Lightweight, cross-platform (Windows & Linux X11/Wayland) desktop pet built in Rust with native transparent click-through rendering, optional Live2D Cubism Native integration, an on-demand Tauri v2 control panel, local SQLite memory & affection, multi-backend streaming chat (Direct LLM / Agent Link v1 / Hermes TUI Gateway / OpenClaw Gateway v4 / Companion MCP), privacy-first in-memory vision, local voice VAD/KWS/PTT, OneBot v11 channel + Hub, and low-latency TTS + WASAPI/ALSA audio playback.

- **Status** — Windows x64 validation in progress. See the [verification log](docs/native-verification.zh-CN.md) for coverage and outstanding live tests. [Plugins](docs/development.zh-CN.md#验证插件独立更新) support local checks, per-plugin HTTPS updates and rollback while external parity tests remain pending.
- **License**: Pure MIT for `mea-pet-rs` source code (see [`LICENSE`](LICENSE)). Third-party optional **Live2D Cubism Core** (`third_party/CubismSdkForNative/`), character sprites, and voice models are **not** included in this repository and remain subject to their respective licenses.

---

## Workspace Layout (19 Crates & Apps)

[`meapet-addons`](crates/meapet-addons) provides the registry for interaction, speech, direct model, Live2D and growth profiles, independent updates, rollback, and a command-line voice pack installer.

### Headless Core Crates (Verified 13/13 with 0 UI / Graphics / WebView Dependencies)

| Crate | Role |
| --- | --- |
| [`crates/meapet-protocol`](crates/meapet-protocol) | NDJSON (4 MiB cap for in-memory image attachments) local IPC (Win32 Named Pipe / Unix `0o600` Socket), `ChatAttachment`, 5-field `ReplySegment`, BCP-47 alias normalization, unified 4-tool `CapabilityRegistry`, Phase 3 & Memory v2 `PanelCommand` / `RuntimeEvent` |
| [`crates/meapet-config`](crates/meapet-config) | `ConfigV2` (`schema_version = 2`, including Phase 2/3 `vision`/`watcher`/`voice_input.asr`/`onebot`/`click_feedback`/`tts.translation`/GSV/`update` & `memory`), 22 provider presets, `$ENV_VAR`/`${ENV_VAR}` placeholder resolver (atomic Win32 `MoveFileExW` / Unix `0o600` save without expanding secrets), lossless v1 → v2 migrator (`config.v1.bak.json`), `pet_window_state.json` / `wizard_window_state.json` with multi-monitor clamping, fail-closed `assert_update_safe` policy |
| [`crates/meapet-memory`](crates/meapet-memory) | Memory v2 SQLite Schema v7 (lossless v6 → v7 upgrade with auto-backup `mea_memory.db.bak.<ts>`), `jieba-rs` FTS5 + optional Embedding RRF hybrid retrieval, Prompt Cache-friendly assembly, bi-temporal soft invalidation, Core Profile / Role Diaries / Lorebook / Time-bound Foresights, Sleep-time Consolidation engine, Markdown export, strict OneBot/Watcher domain isolation, 7-tier affection (`0/10/30/50/70/85/95`, daily cap `15`), metadata-only `file_attachments` |
| [`crates/meapet-conversation`](crates/meapet-conversation) | Segmented reply streaming parser (`<MEAPET_SEGMENT>` & legacy `<MEA_PET_SEGMENT>`), `SentenceBuffer`, single `CancellationToken`/`GenerationGuard`, `TurnPresentation` queue with immediate text-only fallback on TTS failure |
| [`crates/meapet-direct`](crates/meapet-direct) | Streaming & non-streaming Direct LLM clients: OpenAI Chat Completions SSE, OpenAI Responses SSE, Anthropic Messages SSE, Ollama NDJSON (native `ContentPart::Image` multimodal, `complete_text`, OpenAI/Ollama `EmbeddingClient`, retry-before-first-event, 2 MiB line cap, safe errors, reasoning suppression, redacted `Debug`) |
| [`crates/meapet-agent`](crates/meapet-agent) | Unified `AgentBackend` covering **Agent Link v1** ([`docs/agent-link-v1.md`](docs/agent-link-v1.md)), **Hermes TUI Gateway** (JSON-RPC 2.0, `image.attach_bytes`, interactive approval refusal, `session.history` recovery), and **OpenClaw Gateway v4** (persistent Ed25519 identity, `v3` challenge signature, `chat.send` `attachments`, `maxPayload` enforcement) |
| [`crates/meapet-mcp`](crates/meapet-mcp) | Companion MCP Streamable HTTP server ([`docs/backend-and-control.md`](docs/backend-and-control.md) §8): unified 4 tools, concrete IP literals (`127.0.0.1` default), single-IP allowlist, `Host`/`Origin` checks, constant-time Bearer (`>= 32` chars), rate limit, body cap, TLS + `WebPkiClientVerifier` mTLS |
| [`crates/meapet-audio`](crates/meapet-audio) | `rodio`/`cpal` WAV & PCM playback, real-time 0–100% volume control, 150 ms `EchoGate`, bubble duration helper `max(min_bubble_ms, audio_duration_ms + 500)` |
| [`crates/meapet-tts`](crates/meapet-tts) | Dynamic `sherpa-onnx` v2.0.1 C API loader, native ONNX Mea VITS, serialized native GPT-SoVITS with offline Mandarin readback and bounded retries (first seed `0`), MiMo cloud TTS, non-LLM cross-language translation (max 3 attempts/segment), offline ONNX/VITS/GSV voice pack scanner, unified `TtsRouter`, honest `--doctor` |
| [`crates/meapet-vision`](crates/meapet-vision) | Privacy-first in-memory PNG screen/window capture (Win32 GDI / Linux Wayland `grim` stdout pipe, zero disk writes, per-shot single-use consent lock, `allow_cloud` gate, Agent-mode no-relay policy), `enumerate_visible_windows`, Ollama/MiMo vision relay, proactive idle-only `Watcher` (default OFF) |
| [`crates/meapet-voice`](crates/meapet-voice) | `EchoGate`-coupled 512-sample `VadSegmenter` (dynamic `sherpa-onnx` Silero VAD preferred + energy fallback), dynamic `sherpa-onnx` v2.0.1 offline/streaming ASR (`SenseVoice` / `Whisper` / `Zipformer`) + OpenAI-compatible HTTP ASR, streaming KWS wake-word (`SherpaKwsDetector` + `LiveKwsListener`), Win32 `RegisterHotKey` PTT (rejects bare keys, zero `WH_KEYBOARD_LL`), `cpal` live capture & diagnostics |
| [`crates/meapet-onebot`](crates/meapet-onebot) | Zero-I/O CQ codec (exact unescape order, SSRF-safe placeholders), all 4 OneBot v11 transports (`forward_ws`, `reverse_ws`, `http_api`, `http_post`) + bidirectional Hub (17-action allowlist, 8 MiB cap, broadcast-before-filter, serial `PendingTurn` queue) |
| [`crates/meapet-core`](crates/meapet-core) | `AppRuntime` orchestrator, body-zone interaction engine, Memory v2 sleep-time consolidation worker & domain isolation, `RuntimeEvent` broadcast bus, unified `AgentBackend`/MCP/OneBot/Vision/Voice/Watcher lifecycle, read-only GitHub Release update checker, IPC dispatcher, unified `--doctor --doctor-format json` |

### Platform & Desktop Shell Crates / Apps (5 Crates & Apps)

| Crate / App | Role |
| --- | --- |
| [`crates/meapet-layer-shell`](crates/meapet-layer-shell) | Wayland `zwlr_layer_shell_v1` transparent overlay, multi-rect `wl_region` input mask, `wl_pointer` forwarding (safe non-Linux stubs) |
| [`crates/meapet-live2d-sys`](crates/meapet-live2d-sys) | Optional (`feature = "cubism"`) 15-fn C ABI shim over Live2D Cubism Native 5-r.5 with compile-time embedded shaders |
| [`crates/meapet-pet-window`](crates/meapet-pet-window) | Native frameless transparent pet window (generated gray square, local PNG/WebP appearance plugins and an optional feature build), alpha click-through, drag, right-click, live bottom-center scaling & OpenGL `glViewport` Live2D zoom/offset/FPS tuner, multi-monitor work-area enumeration, `PetWindowHooks` host integration |
| [`apps/meapet-desktop`](apps/meapet-desktop) | Desktop host: `--doctor`, `--headless`, and GUI mode (pet window + native Win32 tray & pet right-click context menu + Linux `StatusNotifierItem` DBus bridge + `pet_window_state.json` persistence + fullscreen Win32 drag-region selector + Ink-Sakura Night transparent speech bubble + per-shot consent dialog + Wayland bubble hook + local IPC) |
| [`apps/meapet-panel`](apps/meapet-panel) | On-demand Tauri v2 panel with local tasks and plugin review (vanilla HTML/CSS/ESM, zero `node_modules`, zero XSS sinks), Ink-Sakura Night theme, Chinese IME guards: Chat Timeline (with image/file attachments & voice toggle), 5-subview Memory Notebook, complete 22-provider ConfigV2 Wizard (Phase 1–3 & Memory v2), Diagnostics, Live2D Viewport Tuner & Controls |

---

## Verified Phase 3 & Memory v2 Highlights (Windows x64)

- **Workspace Tests**: `cargo test --workspace --locked` — **157/157 passed** (0 failed, 0 ignored), plus **3/3 real `sherpa-onnx-c-api.dll` v2.0.1 smoke tests** (Silero VAD + Zipformer ASR + KWS KeywordSpotter).
- **Strict Clippy**: `cargo clippy --workspace --all-targets --locked -- -D warnings` (default & `--all-features`) — **0 warnings**.
- **Headless Isolation**: `cargo tree` audit across all **13** core crates — **0 UI/graphics/WebView dependencies** (`meapet-memory` additionally maintains **0 HTTP / 0 tokio** dependencies).
- **Phase 3 Deliverables** (see [`docs/adr/0004-phase3-completion.md`](docs/adr/0004-phase3-completion.md)):
  - **3A**: Body-zone pat/click interaction engine (`interaction_voices/` + cooldown + affection), `pet_window_state.json` & `wizard_window_state.json` persistence with multi-monitor clamping, native Win32 pet right-click context menu & live tray status, live bottom-center sprite scaling & OpenGL Live2D viewport zoom/offset/FPS tuner.
  - **3B**: `meapet-voice` dynamic `sherpa-onnx` v2.0.1 ASR (`SenseVoice`/`Whisper`/`Zipformer` online+offline) + OpenAI-compatible HTTP `/audio/transcriptions`, priority Silero VAD + `LiveVoiceSession` `cpal` loop, `AppRuntime`-integrated global PTT & dual-privacy-gated KWS wake-word listener (`LiveKwsListener`), in-memory multimodal chat attachments (`file_attachments` stores only `[{file_name, sha256}]`), proactive idle-only screen Watcher (default OFF) & fullscreen Win32 drag-to-select region overlay.
  - **3C**: Complete 22-provider `meapet-panel` ConfigV2 wizard with progressive OneBot disclosure & connectivity/TTS audition probes, dedicated serialized `GptSovitsBackend` (`seed=0`), non-LLM cross-language TTS translation (max 3 requests/segment), offline voice pack scanner, read-only GitHub Release update checker + fail-closed `assert_update_safe` policy, and Linux `StatusNotifierItem` DBus bridge.
- **Memory v2 Deliverables** (see [`docs/adr/0005-memory-v2.md`](docs/adr/0005-memory-v2.md)):
  - Direct-mode companion memory engine on **SQLite Schema v7** (lossless v6 → v7 upgrade with automatic `mea_memory.db.bak.<ts>` backup & `jieba-rs` FTS5 backfill).
  - 4-stage hybrid retrieval: Lorebook keyword trigger → `jieba-rs` FTS5 BM25 → optional OpenAI/Ollama dense embedding cosine similarity (2 s foreground timeout) → RRF fusion + `chat_history_fts` fallback.
  - Prompt Prefix Cache-friendly multi-turn assembly, bi-temporal soft invalidation, background Sleep-time Consolidation worker, Markdown export, strict `MemoryScope` privacy isolation (OneBot groups/non-owner DMs never see owner profile/diaries/foresights; Watcher observations never persist to memory), and a 5-subview Memory Notebook UI in `meapet-panel`.
- **Windows Release Binary Sizes** (measured in Phase 3 Release E2E):
  - `meapet-desktop.exe`: **`22.221 MiB`** (default) / **`22.643 MiB`** (`--features live2d`)
  - `meapet-panel.exe`: **`8.967 MiB`** (complete Tauri v2 static UI, zero `node_modules`)
  - `meapet-pet-window.exe`: **`1.543 MiB`**
- **Live Release E2E Measurements**:
  - **Headless Dual-Process IPC (`meapet-desktop.exe --headless` ↔ `meapet-panel.exe --smoke-test`, 25× Ping)**: `connect=0.097 ms`, **`p50=0.022 ms / p95=0.039 ms / max=0.344 ms`**, `chinese_text_preserved=true`, exit `0`, `0` orphans.
  - **Live GUI Static Sprite (`meapet-desktop.exe`, tray + bubble + window state persistence)**: **`18.48 MiB`** Working Set, `p50=0.024 ms / p95=0.114 ms`, `pet_window_state.json` persisted cleanly on shutdown, `chinese_text_preserved=true`, exit `0`, `0` orphans.
  - **Honest Diagnostics & Legacy Migration (`--doctor --doctor-format json`)**: verified on both clean dirs (`watcher.enabled=false`, `voice.asr=missing_model`, `voice.input_devices=4`, Schema v7 after Memory v2) and temp copies of legacy `config.example.json` (`config.v1.bak.json` created, `$ENV_VAR` preserved unexpanded).

> **Unverified boundaries**: Linux/WSL2 runtime verification awaits a persistent Linux Rust toolchain in WSL2; live paid cloud API keys, live QQ OneBot clients, external ONNX/GSV weights, physical microphone capture, and desktop Chinese IME selection remain external runtime verification items.

---

## Quickstart

```bash
# Full workspace unit & integration tests (zero Cubism SDK required)
cargo test --workspace --locked

# Strict Clippy (default & all-features when Cubism SDK is present)
cargo clippy --workspace --all-targets --locked -- -D warnings
cargo clippy --workspace --all-targets --all-features --locked -- -D warnings

# Build the desktop, control panel, plugin manager and short-lived skill worker
cargo build --release --locked -p meapet-desktop -p meapet-panel -p meapet-addons -p meapet-skills

# Optional developer build only, requires a separately provided Cubism Native SDK
cargo build --release --locked -p meapet-desktop --features live2d
```

---

## Documentation

- [`HANDOFF.md`](HANDOFF.md) — Current Phase 3 & Memory v2 completion handoff, verified metrics, unverified boundaries
- [`docs/adr/0005-memory-v2.md`](docs/adr/0005-memory-v2.md) — Memory v2 redesign (SQLite Schema v7, FTS5 + Embedding RRF hybrid retrieval, Sleep-time Consolidation, privacy isolation)
- [`docs/adr/0004-phase3-completion.md`](docs/adr/0004-phase3-completion.md) — Phase 3A/3B/3C deliverables, security/headless audits, and Windows x64 Release E2E verification ([ADR index](docs/adr/README.md))
- [`docs/phase3-roadmap.md`](docs/phase3-roadmap.md) — Phase 3 & Memory v2 completion roadmap
- [`docs/adr/0003-phase2-ecosystem-and-audit.md`](docs/adr/0003-phase2-ecosystem-and-audit.md) — Phase 2 ecosystem deliverables & 12-item whole-project audit report
- [`docs/adr/0002-phase1-mvp.md`](docs/adr/0002-phase1-mvp.md) — Phase 1 MVP verification record
- [`docs/adr/0001-phase0-poc.md`](docs/adr/0001-phase0-poc.md) — Frozen Phase 0 PoC benchmark report & architectural decisions
- [`docs/rewrite-plan.md`](docs/rewrite-plan.md) — Original locked rewrite specification & data compatibility contracts
- [`docs/agent-link-v1.md`](docs/agent-link-v1.md) — Agent Link v1 WebSocket protocol specification
- [`docs/backend-and-control.md`](docs/backend-and-control.md) — Backend, Companion MCP, Hermes, OpenClaw & security boundary specification
- [`docs/design-system/MASTER.md`](docs/design-system/MASTER.md) — Ink-Sakura Night visual design system for `meapet-panel`
