# Tier 3 model survey

Date: 2026-12-15. Purpose: to let the human choose a tier 3 provider. No provider is wired in this crate yet.

Intended path: crates/reflex-plan/MODELS.md. The repository's Markdown hook refused to create it, so it lives here until the human allows the path.

## How this was checked

Every fact below was read on the provider's own documentation, pricing, policy or announcement pages on 2026-12-15. Pages were read without logging in, signing up or calling any API, and no request carried project or personal information. The pages were fetched with a web-reading tool that returns summaries, so wording here may paraphrase the page. Check exact figures on the linked page before relying on them.

- **unverified**: the page did not load, or the fact is only in press reports or search snippets.
- **not found**: no official page stated it.

Two URL changes seen on the day: OpenAI's `platform.openai.com/docs/*` redirects (301) to `developers.openai.com/api/docs/*`. Google's `ai.google.dev/*` redirects to `aistudio.google.com/docs/*`.

What Reflex needs from tier 3:

- **Realtime backend.** One persistent bidirectional session. It takes the audio of the held utterance and change-gated, downscaled screen frames, and emits actions while it reasons, as function calls or as structured text lines.
- **Text backend.** A fast model with streaming and schema-constrained output, used over the accessibility tree.

## Realtime multimodal sessions

### OpenAI: Realtime API

- **Models.** The realtime section lists `gpt-realtime-2.1`, `gpt-realtime-2.1-mini`, `gpt-realtime-translate` and `gpt-live-1.1`. https://developers.openai.com/api/docs/models
- **`gpt-realtime-2.1`.** https://developers.openai.com/api/docs/models/gpt-realtime-2.1
  - Endpoint `v1/realtime` only. 128K context, 32K max output.
  - Input: text, audio and image. Output: text and audio. Video is not listed as an input.
  - Function calling: listed. Structured outputs: not listed.
  - Price per 1M tokens: text $4 in, $0.40 cached, $24 out. Audio $32 in, $0.40 cached, $64 out. Image $5 in, $0.50 cached.
  - Reasoning effort is configurable. Higher effort can add latency.
- **`gpt-realtime-2.1-mini`.** Same limits and modalities, image input included. Price per 1M tokens: text $0.60 / $0.06 / $2.40, audio $10 / $0.30 / $20, image $0.80 / $0.08. https://developers.openai.com/api/docs/models/gpt-realtime-2.1-mini
- **`gpt-live-1.1`.** Full-duplex voice on `v1/live/sessions`. Audio and text only, no image, so it cannot take frames. $0.05 per active minute, $0.02 per standby minute. https://developers.openai.com/api/docs/models/gpt-live-1.1
- **Transport.** WebRTC for browsers, WebSocket for servers (https://developers.openai.com/api/docs/guides/realtime). SIP for phone calls (https://developers.openai.com/api/docs/guides/realtime-sip).
- **Continuous input.** https://developers.openai.com/api/docs/guides/realtime-conversations
  - Audio: 24 kHz mono PCM, base64 chunks via `input_audio_buffer.append`, at most 15 MB per chunk.
  - Images: `input_image` content parts in `conversation.item.create`, PNG or JPEG. No video stream: frames are sent one at a time.
  - Image size or rate limits: not found.
- **Actions mid-stream.** Tools are set in `session.tools` or `response.tools`. Arguments stream in `response.function_call_arguments.delta`, and `response.done` carries them complete. No `json_schema` response format exists in `session.update` or `response.create`, so typed actions must come out as function calls. https://developers.openai.com/api/reference/resources/realtime/client-events
- **Session length.** "The maximum duration of a Realtime session is 60 minutes." (realtime-conversations guide)
- **Latency events.** `input_audio_buffer.speech_started` and `speech_stopped` carry audio offsets. `response.created` and `response.output_item.added` mark the start of a response. No server timestamp exists for a network round trip, so it must be measured on the client. https://developers.openai.com/api/reference/resources/realtime/server-events
- **Data use.** https://developers.openai.com/api/docs/guides/your-data
  - API data is not used for training unless the customer opts in.
  - Abuse-monitoring logs are kept "for up to 30 days".
  - `/v1/realtime`: zero data retention (ZDR) eligible "Yes", with no limitations listed.
  - Image inputs are scanned for CSAM, and a flagged image is kept for manual review even under ZDR.
  - Data residency for Realtime: not found.
- **Usage policy.** https://openai.com/policies/usage-policies/ (effective 2026-11-20)
  - Prohibits "automation of high-stakes actions in sensitive areas without human review".
  - Prohibits aggregating or monitoring private information without authorization.
  - No clause specific to computer use or screen capture was found.

### OpenAI: Skydive and computer use

- **Skydive.** Launched 2026-12-14 as "a new interface for your computer that turns words into actions" in the ChatGPT macOS app. https://openai.com/index/meet-skydive/
  - Available to Pro users outside the EEA, UK and Switzerland, and to Business Premium users globally.
  - The page names only the "GPT-6 model family". A specific model id: unverified (press only).
  - **A Skydive API, or a realtime computer-use API for third-party developers: not found.**
  - The page says screen images, video and microphone audio are not saved. It pauses for review before actions like sending or deleting, and stops on Escape pressed twice.
- **Computer use in the API.** A Responses API tool, `{type: "computer"}`, which returns `computer_call` items. https://developers.openai.com/api/docs/guides/tools-computer-use
  - The examples use `gpt-6.2-sol`.
  - It is a request and response tool, not a realtime session.
  - Realtime support is not mentioned. An older `computer-use-preview` page shows Realtime as "Not supported" (unverified: search snippet).
  - The guide says to confirm consequential actions and to treat on-screen text as untrusted.

### Google: Gemini Live API

- **Models.** `gemini-4-live`, `gemini-3.8-live` (Stable), `gemini-3.8-live-extended-thinking` (Stable), `gemini-3.1-flash-live-preview` (Preview, legacy), `gemini-2.5-flash-native-audio-preview-12-2025`. https://aistudio.google.com/docs/models
  - Whether `gemini-4-live` and `gemini-3.8-live` are "native audio" models: unverified.
  - Native-audio models output audio only; text comes through output transcription. https://aistudio.google.com/docs/live-api/capabilities
- **Transport.** A stateful WebSocket, `BidiGenerateContent`. https://aistudio.google.com/api-reference/live
- **Continuous input.**
  - Audio: 16-bit PCM, 16 kHz in, 24 kHz out. https://aistudio.google.com/docs/live-api
  - Video: JPEG or PNG frames, "max 1 frame per second". `mediaResolution` sets the tokens per frame. (capabilities page)
  - Cost per video frame: 70 tokens at LOW or MEDIUM, 280 at HIGH. https://aistudio.google.com/docs/media-resolution
- **Actions mid-stream.** Function calling is supported in Live. https://aistudio.google.com/docs/live-api/tools
  - `behavior: NON_BLOCKING` makes calls asynchronous, and is the default on `gemini-4-live` and `gemini-3.8-live`.
  - `gemini-3.1-flash-live-preview` is sync only. `3.8-live-extended-thinking` is async only.
  - JSON-schema structured output in Live: not found. Actions would come out as function-call arguments.
- **Session length.** https://aistudio.google.com/docs/live-api/session-management
  - Without compression: audio-only 15 min, audio plus video 2 min.
  - One WebSocket connection lasts about 10 minutes.
  - `contextWindowCompression` allows unlimited length. `sessionResumption` tokens stay valid 2 hours. `goAway` warns before a disconnect.
- **Pricing**, paid tier, per 1M tokens. https://aistudio.google.com/docs/pricing
  - `gemini-4-live`, `3.8-live`, `3.8-live-extended-thinking` and `3.1-flash-live-preview`: text in $0.75, image or video in $1.00, audio in $3.00, text out $4.50, audio out $12.00.
  - A free tier exists.
- **Data use.**
  - Unpaid tier: data is used to improve Google products and may be read by human reviewers. https://aistudio.google.com/docs/terms
  - Paid tier: data is not used to improve products, and is logged for abuse detection.
  - Retention: 55 days. https://aistudio.google.com/docs/usage-policies
  - Gemini API zero data retention: not found.
  - On Vertex AI ZDR, Live session resumption caches audio and video for up to 24 h. https://docs.cloud.google.com/vertex-ai/generative-ai/docs/vertex-ai-zero-data-retention
- **Usage terms.** https://aistudio.google.com/docs/terms and https://policies.google.com/terms/generative-ai/use-policy
  - Users must be 18 or older. In the EEA, UK and Switzerland, only paid services may be offered.
  - You are "solely responsible" for what agentic services, computer use included, do, and must not bypass human-confirmation requests.
  - No clause specific to screen streaming was found.

### Google: computer use

- `gemini-2.5-computer-use-preview-10-2025` is shut down. Computer use is now a capability of general models, among them `gemini-3.8-flash` and `gemini-3.5-flash-lite`, for browser, mobile and desktop. https://aistudio.google.com/docs/computer-use
- It is request and response, not Live.
- An action may carry `safety_decision` with `require_confirmation`, which the app must show to the user.

### Anthropic

- **Realtime bidirectional audio or video session API: not found.** Claude models take text and images, not audio. https://platform.claude.com/docs/en/about-claude/models/overview
- **Computer use.** The current tool version is `computer_toolset_20260801`. It is request and response. https://platform.claude.com/docs/en/agents-and-tools/tool-use/computer-use-tool
- Text models are in the text section below.

### Microsoft Azure OpenAI / Foundry realtime

- **Deployments.** `gpt-realtime`, `gpt-realtime-mini`, `gpt-realtime-1.5`, `gpt-realtime-2`, `gpt-realtime-2.1`, `gpt-realtime-2.1-mini`. https://learn.microsoft.com/en-us/azure/ai-foundry/openai/how-to/realtime-audio (updated 2026-12-01)
- **Transport.** WebSocket, WebRTC or SIP on `/openai/v1/realtime`.
- **Continuous input.** Audio pcm16 at 24 kHz. Images as `input_image` items, one frame at a time. Frame-rate limit: not found.
- **Actions mid-stream.** Function tools via `session.update`. Structured output: not found.
- **Session length.** 60 minutes.
- **Pricing.** unverified (pricing page not read).
- **Data use.** https://learn.microsoft.com/en-us/azure/ai-foundry/responsible-ai/openai/data-privacy (updated 2026-12-15)
  - Prompts and completions are not available to OpenAI and are not used for training.
  - The Realtime API does not store input audio.
  - Flagged content may get human review. Approved customers can apply to turn off abuse-monitoring storage, but that opt-out is being withdrawn for newer models: from 2027-01-15 for GPT-6.2 models and later.
  - Retention days: not found.
- **Usage policy.** Microsoft's code of conduct was not read: unverified.

### Amazon Bedrock: Nova 2 Sonic

- **Model.** `amazon.nova-2-sonic-v1:0`. https://docs.aws.amazon.com/bedrock/latest/userguide/model-card-amazon-nova-2-sonic.html
- **Transport.** `InvokeModelWithBidirectionalStream`, a persistent bidirectional stream.
- **Continuous input.** Speech and text only. **Image and video input are not supported, so it cannot take frames.**
- **Actions mid-stream.** Asynchronous tool use.
- **Session length.** A connection limit of 8 minutes.
- **Pricing.** unverified (the table did not render).
- **Data use.** Model providers have no access to prompts (https://docs.aws.amazon.com/bedrock/latest/userguide/data-protection.html). Whether Bedrock's retention modes cover this API: unverified.

### xAI: Grok Voice Agent API

- **Models.** `grok-voice-3.0`, alias `grok-voice-latest`. https://docs.grok.com/developers/model-capabilities/audio/voice-agent
- **Transport.** WebSocket at `wss://api.x.ai/v1/realtime`.
- **Continuous input.** Audio and text. Image input: not found.
- **Actions mid-stream.** Function and MCP tools.
- **Pricing.** $0.08 per minute. https://docs.grok.com/developers/pricing
- **Data use.** Requests are stored for 30 days and not used for training without permission. A ZDR option exists, but whether it covers voice is not stated. https://docs.grok.com/developers/faq/security
- **Usage policy.** unverified (the page returned 403).

### Alibaba Cloud Model Studio: Qwen-Omni-Realtime

- **Models.** `qwen3.8-omni-flash-realtime` (recommended), `qwen3.5-omni-plus-realtime`, `qwen3.5-omni-flash-realtime`. https://www.alibabacloud.com/help/en/model-studio/realtime
- **Transport.** WebSocket or WebRTC.
- **Continuous input.** Audio, images and video. Images are JPG only, up to 1080p and 256 KB, at about 1 per second.
- **Actions mid-stream.** Function calling and remote MCP. Structured output: not found.
- **Session length.** Up to 120 minutes.
- **Pricing.** Token conversion rates only. Dollar prices: not found.
- **Data use.** https://www.alibabacloud.com/help/en/model-studio/data-retention-policy
  - No training without authorization. Retention of 30 days or less.
  - ZDR per workspace covers `qwen3.8-omni-flash-realtime`.
  - Flagged content can be kept up to 2 years, and that review cannot be turned off.
- **Usage policy.** not found.

### Mistral

- Realtime transcription (`voxtral-mini-transcribe-realtime-3`, WebSocket) and speech output exist. https://docs.mistral.ai/studio/audio
- A bidirectional session with image input and tool calls: not found.

## Text plan backend

### OpenAI

- **`gpt-6-luna`.** https://developers.openai.com/api/docs/models/gpt-6-luna
  - "Most efficient" model. Text and image in, text out. 1.05M context.
  - Streaming, structured outputs and function calling are listed.
  - $0.10 in, $0.01 cached, $0.50 out per 1M tokens. Fast mode costs twice as much.
  - EU data residency is available at a 10% premium.
- **`gpt-6.1-terra`.** "Fast, efficient … precise computer use". Same features. $1 in, $0.05 cached, $5 out. https://developers.openai.com/api/docs/models/gpt-6.1-terra
- **Strict `json_schema` mode.** unverified: the Structured Outputs guide was not opened. The model pages say "structured outputs".
- **Data.** `/v1/responses` and `/v1/chat/completions` are ZDR eligible "with limitations". There is no training by default and abuse logs are kept up to 30 days (your-data page, above).

### Google

- **Models.** `gemini-3.8-flash` and `gemini-3.6-flash` (stable). Flash-Lite: `gemini-3.5-flash-lite`, `gemini-3.1-flash-lite`. https://aistudio.google.com/docs/models
- **Pricing**, paid, per 1M tokens. https://aistudio.google.com/docs/pricing
  - `gemini-3.8-flash`: $0.75 in and $3.75 out until 2026-12-31, then $1.50 / $7.50 from 2027-01-01.
  - `gemini-3.5-flash-lite`: $0.30 in, $2.50 out.
- **Structured output.** `responseJsonSchema`, with streaming of valid partial JSON. Some keywords are silently ignored, so validate locally. https://aistudio.google.com/docs/structured-output.md?generate-content=true
- **Data.** As for Live above: the unpaid tier may be used for improvement, and the paid tier is kept 55 days for abuse monitoring.

### Anthropic

- **`claude-haiku-5-5`.** $0.10 in and $0.50 out per 1M tokens for prompts up to 100k tokens, $0.50 / $2.50 above. https://platform.claude.com/docs/en/about-claude/pricing
- **`claude-sonnet-5-5`.** $2 in, $10 out.
- Both take image input and have a 1M context.
- **Structured outputs.** `output_config.format` with `type: "json_schema"`, compatible with streaming. https://platform.claude.com/docs/en/build-with-claude/structured-outputs
- **Data.**
  - Not used for training by default. https://privacy.claude.com/en/articles/7996868-is-my-data-used-for-model-training
  - Deleted within 30 days. https://privacy.claude.com/en/articles/7996866-how-long-do-you-store-my-organization-s-data
  - The API retention page says prompts are not retained by default except for some "Covered Models". The two pages word this differently. https://platform.claude.com/docs/en/manage-claude/api-and-data-retention
  - ZDR is available through sales. Structured outputs cache the schema up to 24 h.
- **Usage policy.** https://www.anthropic.com/legal/aup (effective 2026-12-08)
  - Consumer-facing agents must disclose that users are talking to AI.
  - The developer is responsible for actions agents take through tools.

## Comparison

| Provider | Realtime session with frames | How actions come out | Session limit | Frame price | Training on API data | Retention | Zero retention |
|---|---|---|---|---|---|---|---|
| OpenAI `gpt-realtime-2.1` / `-mini` | Yes: WebSocket or WebRTC, audio and images | Function calls, streamed | 60 min | $5 / $0.80 per 1M image tokens | No (opt-in only) | Up to 30 days | Yes for `/v1/realtime` |
| Azure OpenAI realtime | Yes: the same models | Function calls | 60 min | unverified | No | not found | Opt-out being withdrawn for new models |
| Google `gemini-4-live` / `3.8-live` | Yes: WebSocket, audio and frames at 1 fps or less | Function calls, async by default | 2 min with video, unless compression is on | $1.00 per 1M (70 tokens per frame at LOW) | Unpaid tier yes, paid tier no | 55 days (paid) | Gemini API: not found. Vertex: yes, with caveats |
| Alibaba Qwen-Omni-Realtime | Yes: audio, images, video | Function calls | 120 min | not found | No | 30 days or less, flagged content up to 2 years | Yes, per workspace |
| Amazon Nova 2 Sonic | No frames | Async tools | 8 min | n/a | No provider access | unverified | unverified |
| xAI Grok Voice | Frames not found | Function calls | not stated | n/a | No | 30 days | Yes, voice coverage not stated |
| Anthropic | No realtime session | n/a | n/a | n/a | No | 30 days | Yes, through sales |
| OpenAI Skydive | Not available to developers | n/a | n/a | n/a | n/a | n/a | n/a |

| Text backend | Model | Price in / out per 1M tokens | Schema output with streaming |
|---|---|---|---|
| OpenAI | `gpt-6-luna` | $0.10 / $0.50 | Listed. Strict mode unverified |
| Google | `gemini-3.5-flash-lite` | $0.30 / $2.50 | Yes (`responseJsonSchema`) |
| Google | `gemini-3.8-flash` | $0.75 / $3.75, doubling 2027-01-01 | Yes |
| Anthropic | `claude-haiku-5-5` | $0.10 / $0.50 up to 100k-token prompts | Yes (`json_schema`) |

## How the leading candidates map onto `LlmProvider` / `LlmSession`

These are sketches from the documentation above. None is implemented: this crate has no network code.

**OpenAI Realtime (WebSocket, `wss://…/v1/realtime?model=gpt-realtime-2.1`):**

- `connect`: open the socket and send `session.update` with the instructions (`SessionConfig::system`) and one function tool, `emit_line`. The tool's parameters are `line_schema()` adapted to the function-parameter dialect. Wait for `session.updated`. The time this takes is the connection clock.
- `send(Text)`: `conversation.item.create` with an `input_text` part.
- `send(Frame)`: `conversation.item.create` with an `input_image` part (base64 PNG or JPEG).
- `send(Audio)`: `input_audio_buffer.append`, resampled to 24 kHz PCM.
- `commit`: `input_audio_buffer.commit` when audio was sent, then `response.create`.
- `recv`: map `response.function_call_arguments.done`, or the accumulated `.delta`s, to `Delta(json + "\n")`, so each function call becomes one line. `response.output_text.delta` passes through. `response.done` maps to `TurnDone`. A socket close maps to `Closed`.
- `round_trip`: time a cheap client event that gets an immediate server event. A WebSocket ping/pong would also do.
- `usage`: sum the `usage` field of each `response.done`.
- Function-call outputs need a `function_call_output` item. The planner's `[feedback]` text can be sent as that item.

**Google Gemini Live (WebSocket, `BidiGenerateContent`):**

- `connect`: open the socket and send `setup` with the model, `systemInstruction` and one function declaration, `emit_line`. Wait for `setupComplete`.
- `send(Text)`: `clientContent` turns.
- `send(Frame)`: `realtimeInput.video`. Frames must stay at or under 1 fps, which the change gate already favours.
- `send(Audio)`: `realtimeInput.audio`, 16 kHz PCM.
- `commit`: `clientContent.turnComplete: true`, or `audioStreamEnd` after audio.
- `recv`: `toolCall.functionCalls[*].args` becomes `Delta(json + "\n")`. `serverContent.turnComplete` becomes `TurnDone`. `goAway` maps to `Closed` after `timeLeft`, which triggers the planner's one reconnect. Session resumption is a possible later improvement.
- `round_trip`: timed client probe. There is no server timestamp.
- `usage`: from `usageMetadata`.
- Sessions with video are 2 minutes long unless `contextWindowCompression` is on, so it would be on.

**Text backend (Anthropic Messages, OpenAI Responses or Gemini `generateContent`, streamed over HTTPS):**

- `connect`: open and keep one HTTP/2 connection to the API host, and store the system prompt and schema. The connection clock is the TLS and HTTP/2 setup.
- `send(Text)`: append to the pending user turn.
- `commit`: one streaming request with the conversation so far and the schema as the structured-output format: `output_config.format` for Anthropic, `text.format` for OpenAI, `responseJsonSchema` for Gemini.
- `recv`: text deltas become `Delta`. Stream end becomes `TurnDone`.
- `round_trip`: time an HTTP/2 PING on the warm connection.
- `usage`: from the stream's final usage event.
- One request per turn on a warm connection: this is the "request and response provider is still a session" case of D15.

## Recommendation (opinion, not a verified fact)

**Realtime backend: OpenAI `gpt-realtime-2.1-mini` first, `gpt-realtime-2.1` as its stronger sibling.** Of the providers with a realtime session that takes both audio and frames, it has:

- function calls streamed mid-response;
- a 60-minute session, against Gemini's 2 minutes with video unless compression is on;
- zero data retention listed for `/v1/realtime` without limitations;
- no training on API data by default.

Its frame price per token is higher than Gemini's, and Reflex sends few frames because of the change gate. Google `gemini-3.8-live` is the alternative. It is cheaper per frame and async tool calls are the default, but the unpaid tier's data use rules it out, the paid tier keeps data 55 days, and a Gemini API ZDR option was not found. Skydive offers no developer API, so it is not an option.

**Text backend: `claude-haiku-5-5` or `gpt-6-luna`.** They cost the same ($0.10 / $0.50 per 1M tokens) and both offer schema-constrained streaming. Measure both on the fixture task suite before choosing. Strict-schema behaviour of `gpt-6-luna` is unverified. Haiku's structured outputs are documented as compatible with streaming.

**Privacy.** Choosing a realtime backend means screen frames leave the machine. Every frame of whatever app is in front goes to the provider, including anything on screen that is not in the accessibility tree.

- The change gate cuts how many frames are sent, not what they show.
- With the realtime backend, frames are kept up to the provider's retention (30 days for OpenAI unless ZDR is granted, 55 days for Gemini paid). Flagged images may be kept longer for review.
- The text backend sends only the accessibility tree, with secure values scrubbed. That is less than a frame, but it is still screen text.
- Either way, tier 3 runs only on requests tiers 1 and 2 missed. A request that tier 3 solves once becomes a local routine, after which nothing leaves the machine for it.
- Before any run that streams real frames outside the fixture app, the human's go-ahead is required. In code, `PlannerConfig::allow_frames` stays false until then.

**What to ask the human:**

1. Which realtime provider.
2. Whether to apply for zero data retention before enabling frames.
3. Which text provider, or to benchmark both.
4. Where keys live: Keychain service `dev.reflex.tier3`, or an environment variable.

On first-time visual tasks, a monolithic realtime model like Skydive will be faster than Reflex's tier 3. Reflex is the fast, free, private layer for requests the user repeats, with a realtime model behind it for the ones they do not.
