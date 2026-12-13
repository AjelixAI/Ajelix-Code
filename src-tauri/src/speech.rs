//! Realtime dictation: the mic socket lives HERE, not in the renderer.
//!
//! The platform's `/cloud/v1/speech/realtime` accepts a `Bearer` header on the
//! WebSocket upgrade. A browser cannot set that header, which is why chat runs
//! through a BFF that shares a cookie. The desktop has no BFF, so the socket is
//! opened from Rust — the one place the access token already lives.
//!
//! Protocol (OpenAI realtime, relayed verbatim by the platform bridge):
//!   out  {"type":"session.update", ...}            early, per session
//!   out  {"type":"input_audio_buffer.append", audio: <b64 PCM16>}   100ms frames
//!   in   conversation.item.input_audio_transcription.delta|completed
//!   in   input_audio_buffer.speech_started|speech_stopped
//!
//! Nothing is parsed or rewritten except to decide which event the UI gets. The
//! bridge is authoritative about the transcript; a local re-derivation would be
//! a second opinion nobody asked for.

use std::sync::Arc;

use futures_util::{SinkExt, StreamExt};
use serde_json::{json, Value};
use tokio::sync::mpsc;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::tungstenite::Message;

/// What the renderer receives.
pub enum SpeechEvent {
    /// An interim hypothesis for the current turn.
    Delta(String),
    /// A committed turn.
    Final(String),
    /// Server VAD: the user started / stopped speaking.
    SpeechStarted,
    SpeechStopped,
    /// The socket is gone; the reason is user-facing.
    Closed(String),
}

/// One live dictation socket.
///
/// Dropping the handle aborts the pump, which closes the socket. That is the
/// whole teardown story: no explicit close call can be forgotten.
pub struct SpeechSession {
    audio: mpsc::UnboundedSender<String>,
    abort: tokio::task::JoinHandle<()>,
}

impl SpeechSession {
    /// Send one base64 PCM16 frame.
    pub fn append(&self, audio_b64: String) {
        // A closed channel means the pump already ended; the Closed event has
        // told the UI. Dropping the frame is correct.
        let _ = self.audio.send(audio_b64);
    }

    pub fn close(self) {
        self.abort.abort();
    }
}

/// Open a dictation socket and pump it into `emit`.
///
/// `model` is empty by default: the platform resolves the streaming STT model
/// from the tenant catalog. Naming one here would pin the desktop to an id that
/// can be revoked, and would put a model name in renderer-visible traffic.
pub async fn open(
    endpoint: &str,
    access_token: &str,
    model: Option<&str>,
    emit: Arc<dyn Fn(SpeechEvent) + Send + Sync>,
) -> Result<SpeechSession, String> {
    let mut url = endpoint.to_owned();
    if url.starts_with("https://") {
        url = url.replacen("https://", "wss://", 1);
    } else if url.starts_with("http://") {
        url = url.replacen("http://", "ws://", 1);
    }
    if let Some(model) = model.filter(|m| !m.trim().is_empty()) {
        let separator = if url.contains('?') { '&' } else { '?' };
        url = format!("{url}{separator}model={}", urlencoding(model));
    }

    let mut request = url
        .as_str()
        .into_client_request()
        .map_err(|e| format!("invalid speech endpoint: {e}"))?;
    request
        .headers_mut()
        .insert("Authorization", format!("Bearer {access_token}").parse().map_err(|_| "invalid access token".to_string())?);
    request.headers_mut().insert(
        "User-Agent",
        crate::auth::USER_AGENT
            .parse()
            .map_err(|_| "invalid user agent".to_string())?,
    );

    let (socket, _response) = tokio_tungstenite::connect_async(request)
        .await
        .map_err(|e| format!("could not open the dictation stream: {e}"))?;
    let (mut write, mut read) = socket.split();

    // Ask for interim results. Providers ignore what they do not know, and
    // WITHOUT this a finals-only dialect paints nothing until the user stops
    // talking — which reads as "the mic is not working".
    let update = json!({
        "type": "session.update",
        "session": {
            "input_audio_transcription": { "stream": true, "interim_results": true },
            "stream_interim_results": true,
            "turn_detection": null
        }
    });
    write
        .send(Message::Text(update.to_string().into()))
        .await
        .map_err(|e| format!("could not configure the dictation stream: {e}"))?;

    let (audio_tx, mut audio_rx) = mpsc::unbounded_channel::<String>();

    // Writer: frames from the renderer.
    tokio::spawn(async move {
        while let Some(audio) = audio_rx.recv().await {
            let payload = json!({ "type": "input_audio_buffer.append", "audio": audio });
            if write
                .send(Message::Text(payload.to_string().into()))
                .await
                .is_err()
            {
                break;
            }
        }
    });

    // Reader: provider events into the UI.
    let abort = tokio::spawn(async move {
        let closed_reason = loop {
            match read.next().await {
                Some(Ok(Message::Text(text))) => {
                    if let Ok(message) = serde_json::from_str::<Value>(&text) {
                        dispatch(&message, &emit);
                    }
                }
                Some(Ok(Message::Close(frame))) => {
                    break frame
                        .map(|f| f.reason.to_string())
                        .filter(|r| !r.is_empty())
                        .unwrap_or_else(|| "the dictation stream closed".to_owned());
                }
                Some(Ok(_)) => continue,
                Some(Err(error)) => break format!("dictation stream failed: {error}"),
                None => break "the dictation stream ended".to_owned(),
            }
        };
        emit(SpeechEvent::Closed(closed_reason));
    });

    Ok(SpeechSession {
        audio: audio_tx,
        abort,
    })
}

/// Translate one provider message. Unknown types are ignored on purpose: the
/// bridge relays the upstream dialect verbatim, and a new event kind must not
/// break dictation.
fn dispatch(message: &Value, emit: &Arc<dyn Fn(SpeechEvent) + Send + Sync>) {
    let kind = message.get("type").and_then(Value::as_str).unwrap_or("");
    let text = |keys: [&str; 3]| {
        keys.iter()
            .find_map(|key| message.get(*key).and_then(Value::as_str))
            .map(str::to_owned)
            .filter(|value| !value.is_empty())
    };
    match kind {
        "input_audio_buffer.speech_started" => emit(SpeechEvent::SpeechStarted),
        "input_audio_buffer.speech_stopped" => emit(SpeechEvent::SpeechStopped),
        "conversation.item.input_audio_transcription.delta" => {
            if let Some(text) = text(["transcript", "delta", "partial"]) {
                emit(SpeechEvent::Delta(text));
            }
        }
        "conversation.item.input_audio_transcription.completed" => {
            if let Some(text) = text(["transcript", "text", "delta"]) {
                emit(SpeechEvent::Final(text));
            }
        }
        "error" => {
            let detail = message
                .pointer("/error/message")
                .and_then(Value::as_str)
                .unwrap_or("the speech provider reported an error");
            emit(SpeechEvent::Closed(detail.to_owned()));
        }
        _ => {}
    }
}

/// Percent-encode a query value. Only what a model id can contain needs it.
fn urlencoding(value: &str) -> String {
    value
        .bytes()
        .map(|byte| match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                (byte as char).to_string()
            }
            other => format!("%{other:02X}"),
        })
        .collect()
}
