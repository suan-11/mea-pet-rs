# MeaPet PC (Rust Rewrite)

The default desktop pet is a plain 128×128 gray square generated in Rust. Portable builds contain no character images, Live2D models, Cubism binaries, WebView, Node, or Python runtime. User-installed appearance profiles or local PNG/WebP/Live2D files activate immediately on demand.

- [Windows 原生交互面板与桌宠说明](docs/native-panel.zh-CN.md) · [聊天工具与审批协议](docs/chat-tools.zh-CN.md) · [聊天发 QQ 说明](docs/onebot-owner-chat.zh-CN.md)
- [Windows 独立版、Rust 开发和原生语音验收指南](docs/development.zh-CN.md) · [本机结果与待验收项](docs/native-verification.zh-CN.md)
- [任务与技能安装指南](docs/harness-install.zh-CN.md) · [架构与连接器边界](docs/harness-connectors.zh-CN.md)

Lightweight desktop companion built in Rust with native transparent click-through rendering, optional Live2D Cubism Native integration, a **native Win32 control panel** (`apps/meapet-native-panel`, zero WebView), local SQLite Memory v2 & affection, multi-backend streaming chat with **Direct native tool calling** (OneBot, local skills, memory/todo edits, model connectors, loopback MCP client) plus Agent Link v1 / Hermes / OpenClaw / Companion MCP, privacy-first in-memory vision, local voice VAD/KWS/PTT, and low-latency TTS + WASAPI/ALSA audio playback.

- **Status** — Active Windows x64 development on `main` (Rust `1.97+`), backed by multi-platform CI ([`.github/workflows/ci.yml`](.github/workflows/ci.yml)) covering `rustfmt --check`, strict workspace `clippy -D warnings`, Windows full workspace tests + PowerShell 7/5.1 legacy importer (`tests/import-legacy.ps1`) + core package smoke, and Linux (`ubuntu-latest`) tests across all 15 headless core crates plus platform crate compile-checks (`meapet-layer-shell`, `meapet-pet-window`, `meapet-desktop`). Tag-triggered public Windows core packaging ([`.github/workflows/release.yml`](.github/workflows/release.yml) + [`scripts/package-release-windows.ps1`](scripts/package-release-windows.ps1)) builds `MeaPet-win64-core-v<version>.zip` and `SHA256SUMS.txt` directly matching the built-in read-only updater (`crates/meapet-core/src/updater.rs`). External live verification (real cloud keys, real QQ recipients, physical microphone, Linux GUI runtime) remains tracked in [`HANDOFF.md`](HANDOFF.md) and [`docs/native-verification.zh-CN.md`](docs/native-verification.zh-CN.md).
- **License**: Pure MIT for `mea-pet-rs` source code (see [`LICENSE`](LICENSE)). Optional third-party **Live2D Cubism Core**, character sprites, and voice models are **not** included in this repository and remain subject to their respective licenses.
- **Archived Legacy UI**: The retired Tauri/WebView2 panel and early static design prototypes have been archived under [`archive/`](archive/README.md) and excluded from the Cargo workspace.

---

## Workspace Layout (20 Active Crates & Apps)

### Headless & Core Crates (15 Crates)

| Crate | Role |
| --- | --- |
| [`crates/meapet-protocol`](crates/meapet-protocol) | NDJSON (4 MiB cap for in-memory image attachments) local IPC (Win32 Named Pipe / Unix `0o600` Socket), verified panel process binding, `ChatAttachment`, 5-field `ReplySegment`, BCP-47 alias normalization, unified `CapabilityRegistry`, `PanelCommand` / `RuntimeEvent` |
| [`crates/meapet-config`](crates/meapet-config) | `ConfigV2` (`schema_version = 2`), 22 provider presets, multi-capability model router & billing/privacy grants, `$ENV_VAR`/`${ENV_VAR}` placeholder resolver (atomic Win32 `MoveFileExW` / Unix `0o600` save without expanding secrets), lossless v1 → v2 migrator, multi-monitor window state clamping, fail-closed `assert_update_safe` policy |
| [`crates/meapet-memory`](crates/meapet-memory) | Memory v2 SQLite Schema v7 (lossless v6 → v7 upgrade with auto-backup `mea_memory.db.bak.<ts>`), `jieba-rs` FTS5 + optional Embedding RRF hybrid retrieval, Prompt Cache-friendly assembly, bi-temporal soft invalidation, Core Profile / Role Diaries / Lorebook / Foresights, Sleep-time Consolidation, Markdown export, strict OneBot/Watcher domain isolation, affection scoring (`0..=100`, daily cap `15`), metadata-only `file_attachments` |
| [`crates/meapet-conversation`](crates/meapet-conversation) | Segmented reply streaming parser (`<MEAPET_SEGMENT>` & legacy `<MEA_PET_SEGMENT>`), `SentenceBuffer`, single `CancellationToken`/`GenerationGuard`, `TurnPresentation` queue with immediate text-only fallback on TTS failure |
| [`crates/meapet-direct`](crates/meapet-direct) | Streaming & non-streaming Direct LLM clients: OpenAI Chat Completions SSE (with native function/tool calling), OpenAI Responses SSE, Anthropic Messages SSE, Ollama NDJSON (native `ContentPart::Image` multimodal, `complete_text`, OpenAI/Ollama `EmbeddingClient`, retry-before-first-event, 2 MiB line cap, safe errors, reasoning suppression, redacted `Debug`) |
| [`crates/meapet-agent`](crates/meapet-agent) | Unified `AgentBackend` covering **Agent Link v1** ([`docs/agent-link-v1.md`](docs/agent-link-v1.md)), **Hermes TUI Gateway**, and **OpenClaw Gateway v4**, plus `TaskService`, CLI connection adapters (`claude_print` / ACP), and local skill generation/handoff orchestration |
| [`crates/meapet-mcp`](crates/meapet-mcp) | Companion MCP Streamable HTTP server ([`docs/backend-and-control.md`](docs/backend-and-control.md) §8): unified 4 tools, concrete IP literals (`127.0.0.1` default), single-IP allowlist, `Host`/`Origin` checks, constant-time Bearer (`>= 32` chars), rate limit, body cap, TLS + `WebPkiClientVerifier` mTLS |
| [`crates/meapet-audio`](crates/meapet-audio) | `rodio`/`cpal` (with patched Windows WASAPI support in `third_party/cpal`) WAV & PCM playback, real-time 0–100% volume control, 150 ms `EchoGate`, bubble duration helper `max(min_bubble_ms, audio_duration_ms + 500)` |
| [`crates/meapet-tts`](crates/meapet-tts) | Dynamic `sherpa-onnx` v2.0.1 C API loader, native ONNX Mea VITS, serialized native GPT-SoVITS (`tools/meapet-gsv`) with offline Mandarin readback and bounded retries (first seed `0`), MiMo cloud TTS, non-LLM cross-language translation (max 3 attempts/segment), offline voice pack scanner, unified `TtsRouter`, honest `--doctor` |
| [`crates/meapet-vision`](crates/meapet-vision) | Privacy-first in-memory PNG screen/window capture (Win32 GDI / Linux Wayland `grim` stdout pipe, zero disk writes, per-shot single-use consent lock, `allow_cloud` gate, Agent-mode no-relay policy), `enumerate_visible_windows`, Ollama/MiMo vision relay, proactive idle-only `Watcher` (default OFF) |
| [`crates/meapet-voice`](crates/meapet-voice) | `EchoGate`-coupled 512-sample `VadSegmenter` (dynamic `sherpa-onnx` Silero VAD preferred + energy fallback), dynamic `sherpa-onnx` v2.0.1 offline/streaming ASR (`SenseVoice` / `Whisper` / `Zipformer`) + OpenAI-compatible HTTP ASR, streaming KWS wake-word (`SherpaKwsDetector` + `LiveKwsListener`), Win32 `RegisterHotKey` PTT (rejects bare keys, zero `WH_KEYBOARD_LL`), `cpal` live capture & diagnostics |
| [`crates/meapet-onebot`](crates/meapet-onebot) | Zero-I/O CQ codec (exact unescape order, SSRF-safe placeholders), all 4 OneBot v11 transports (`forward_ws`, `reverse_ws`, `http_api`, `http_post`) + bidirectional Hub (17-action allowlist, 8 MiB cap, broadcast-before-filter, serial `PendingTurn` queue) |
| [`crates/meapet-addons`](crates/meapet-addons) | Plugin registry for interaction (API 1), speech/model/Live2D/growth profiles (API 2), CLI adapters (API 3), per-plugin HTTPS updates with SHA-256 verification, rollback, and CLI voice pack installer |
| [`crates/meapet-skills`](crates/meapet-skills) | Local verifiable skill workflows (`Skill v1`), FTS5 catalog search, independent regression validation, and short-lived isolated worker process (`meapet-skill-worker`, Windows AppContainer + Job Object) |
| [`crates/meapet-core`](crates/meapet-core) | `AppRuntime` orchestrator, Direct native tool calling catalog & evidence-checked execution (`tools_status`, `onebot_*`, `local_skill`, `memory_profile`, `todo_edit`, `compact_context`, `connector_request`, loopback `mcp_*`), selective save-before-cancel config hot-reload, body-zone interaction, Memory v2 consolidation, read-only GitHub Release updater, IPC dispatcher, unified `--doctor --doctor-format json` |

### Platform & Desktop Shell Crates / Apps (5 Crates & Apps)

| Crate / App | Role |
| --- | --- |
| [`crates/meapet-layer-shell`](crates/meapet-layer-shell) | Wayland `zwlr_layer_shell_v1` transparent overlay, multi-rect `wl_region` input mask, `wl_pointer` forwarding (safe non-Linux stubs) |
| [`crates/meapet-live2d-sys`](crates/meapet-live2d-sys) | Optional (`feature = "cubism"`) 15-fn C ABI shim over Live2D Cubism Native 5 with compile-time embedded shaders |
| [`crates/meapet-pet-window`](crates/meapet-pet-window) | Native frameless transparent pet window (generated gray square, local PNG/WebP appearance files/plugins, optional Live2D feature), alpha click-through, drag, right-click, live bottom-center scaling & OpenGL Live2D viewport tuner, multi-monitor work-area enumeration, `PetWindowHooks` host integration |
| [`apps/meapet-desktop`](apps/meapet-desktop) | Desktop host: `--doctor`, `--headless`, and GUI mode (pet window + native Win32 tray & right-click menu + local appearance picker + floating quick-input box + Linux `StatusNotifierItem` DBus bridge + `pet_window_state.json` persistence + fullscreen Win32 drag-region selector + transparent speech bubble + per-shot consent dialog + local IPC) |
| [`apps/meapet-native-panel`](apps/meapet-native-panel) | Primary Windows native Win32/GDI control panel (zero WebView / zero `node_modules`): 8-tab navigation (对话、养成、记忆、工具、任务、插件、设置、诊断), Ink-Sakura Night & Warm Light themes, Markdown rendering with drag-select copy, IME composition guards, in-memory attachment previews, voice/watcher window picker controls, 7-group collapsible ConfigV2 settings (with 22 built-in provider presets, mic & offline voice-pack scan/one-click AISHELL-3 install & hot-reload, and live pet viewport/expression/motion controls), mode-aware `ClearMemory` with secondary confirmation, MCP/connector/plugin management, live connectivity/TTS audition probes, and 96–192 DPI zero-overlap layouts |

---

## Quickstart

```powershell
# Formatting and strict Clippy checks (matches GitHub Actions lint job)
cargo fmt --all -- --check
cargo clippy --workspace --all-targets --locked -- -D warnings

# Run default workspace tests (matches GitHub Actions CI, zero Cubism SDK required)
cargo test --workspace --locked

# Build the desktop host, native Win32 panel, plugin manager, and isolated skill worker
cargo build --release --locked -p meapet-desktop -p meapet-native-panel -p meapet-addons -p meapet-skills

# Assemble a clean public Windows x64 core zip + SHA256SUMS.txt (zero models / WebView / user data)
./scripts/package-release-windows.ps1 -Profile release
# Add -StaticCrt for zero VC++ Redistributable dependency on clean Windows machines
./scripts/package-release-windows.ps1 -Profile release -StaticCrt

# Optional Live2D developer build (requires a separately provided Cubism Native SDK)
cargo build --release --locked -p meapet-desktop --features live2d

# Test legacy profile importer (Windows PowerShell 5.1 / PowerShell 7)
./tests/import-legacy.ps1
```

To cut a public Windows release, update [`CHANGELOG.md`](CHANGELOG.md), bump `[workspace.package].version` in [`Cargo.toml`](Cargo.toml) (e.g. `0.2.0-rc.1` or `0.2.0`), and push the matching `vX.Y.Z[-prerelease]` tag (or dry-run [`Release`](.github/workflows/release.yml) via `workflow_dispatch` with `dry_run=true`). For staging an isolated Windows native preview directory with existing profiles, see [`docs/native-panel.zh-CN.md`](docs/native-panel.zh-CN.md) (`scripts/build-win32-preview.ps1`) and [`scripts/import-legacy.ps1`](scripts/import-legacy.ps1).

---

## Documentation

- [`CHANGELOG.md`](CHANGELOG.md) — Public release changelog and `v0.2.0-rc.1` pre-release notes
- [`HANDOFF.md`](HANDOFF.md) — Current handoff notes, DialogueFlow 2 status, verified metrics, and unverified boundaries
- [`docs/native-panel.zh-CN.md`](docs/native-panel.zh-CN.md) — Native Win32 panel & desktop pet usage, appearance switching, and isolated UI test commands
- [`docs/chat-tools.zh-CN.md`](docs/chat-tools.zh-CN.md) — Direct chat tool calling & approval contracts
- [`docs/onebot-owner-chat.zh-CN.md`](docs/onebot-owner-chat.zh-CN.md) — Owner QQ messaging & task completion notifications via OneBot
- [`docs/optional-settings-review.zh-CN.md`](docs/optional-settings-review.zh-CN.md) — Optional feature behavior & `reload_config` fix record
- [`docs/harness-install.zh-CN.md`](docs/harness-install.zh-CN.md) & [`docs/harness-connectors.zh-CN.md`](docs/harness-connectors.zh-CN.md) — Skill task workflow & CLI connector boundaries
- [`docs/mcp-loopback-guide.zh-CN.md`](docs/mcp-loopback-guide.zh-CN.md) — Loopback MCP client security boundaries & built-in Skill v1 templates
- [`docs/real-machine-verification.zh-CN.md`](docs/real-machine-verification.zh-CN.md) — Real-machine & external channel acceptance checklist
- [`docs/development.zh-CN.md`](docs/development.zh-CN.md) & [`docs/native-verification.zh-CN.md`](docs/native-verification.zh-CN.md) — Standalone Windows build, native speech setup, and verification logs
- [`docs/adr/README.md`](docs/adr/README.md) — Architecture Decision Records (Phase 0–3 & Memory v2)
- [`docs/agent-link-v1.md`](docs/agent-link-v1.md) — Agent Link v1 WebSocket protocol specification
- [`docs/backend-and-control.md`](docs/backend-and-control.md) — Backend, Companion MCP, Hermes, OpenClaw & security boundary specification
- [`archive/README.md`](archive/README.md) — Archived legacy WebView panel and early UI prototypes
