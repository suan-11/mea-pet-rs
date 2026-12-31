//! One request per phase. Selection and third-party composition are private.
//! Only a reply about an already known outcome may update the owner's bubble.
use super::*;

impl AppRuntime {
    pub(crate) async fn select_owner_tool(
        &self,
        turn: &Turn,
        system: &str,
        request: &Value,
    ) -> Result<Value, Unavailable> {
        let raw = self
            .short_chat(turn, "select", system.to_owned(), request.to_string(), None)
            .await?;
        let raw = raw.trim();
        let json = raw
            .strip_prefix("```json")
            .or_else(|| raw.strip_prefix("```"))
            .and_then(|s| s.strip_suffix("```"))
            .unwrap_or(raw);
        serde_json::from_str(json.trim()).map_err(|_| Unavailable::Invalid)
    }

    // Drive the HTTP future in this scope. Dropping the turn on timeout or
    // cancellation drops the reader too, with no producer left to post deltas.
    pub(super) async fn stream_owner_text(
        &self,
        turn: &Turn,
        fact: Fact,
        client: &DirectClient,
        request: &CanonicalChatRequest,
        stop: &CancellationToken,
    ) -> Result<String, Unavailable> {
        let (tx, mut rx) = mpsc::channel(16);
        let reader = async move {
            client
                .clone()
                .single_attempt()
                .stream_into(request, stop.clone(), &tx)
                .await
                .map_err(|e| match e.category {
                    ErrorCategory::Timeout => Unavailable::Timeout,
                    ErrorCategory::Cancelled => Unavailable::Stopped,
                    _ => Unavailable::Generation,
                })
        };
        let show = async {
            let mut raw = String::new();
            let mut shown = String::new();
            while let Some(item) = rx.recv().await {
                if stop.is_cancelled() {
                    return Err(Unavailable::Stopped);
                }
                match item {
                    Ok(DirectStreamEvent::TextDelta(piece)) => {
                        raw.push_str(&piece);
                        if raw.len() > 65536 {
                            return Err(Unavailable::Invalid);
                        }
                        if let Some(id) = &turn.display_id {
                            if let Some(text) = policy::plain(&raw) {
                                if text != shown && fact.accepts(&text) {
                                    self.emit(RuntimeEvent::BubbleUpdate {
                                        turn_id: id.clone(),
                                        index: 0,
                                        text: text.clone(),
                                    });
                                    shown = text;
                                }
                            }
                        }
                    }
                    Ok(DirectStreamEvent::StreamDone { .. }) => break,
                    Ok(_) => {} // reasoning/usage stay private
                    Err(_) => return Err(Unavailable::Generation),
                }
            }
            Ok(raw)
        };
        let (_, text) = tokio::try_join!(reader, show)?;
        Ok(text)
    }
}
