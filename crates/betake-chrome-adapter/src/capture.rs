use std::collections::HashMap;
use std::time::Duration;

use betake_adapter_protocol::Bytes;
use betake_adapter_protocol::types::JsonResponse;
use betake_cdp::protocol::network::{
    RequestId, RequestWillBeSent, ResourceType, Response, ResponseReceived, WebSocketCreated,
    WebSocketFrameReceived,
};
use betake_cdp::protocol::target::SessionId;
use betake_lab_adapter::{CapturedJson, JsonWait};
use betake_page_data::response_bodies::{BodyEnd, BodyLimits, BodyRead, Responded, ResponseBodies};
use betake_protocol::Integer;
use tokio::time::Instant;

use crate::media::{Ended, MediaResponses};

pub(crate) struct BodyFetch {
    pub(crate) read: BodyRead<()>,
    pub(crate) session: SessionId,
    pub(crate) request: RequestId,
    pub(crate) encoded_bytes: Option<u64>,
}

pub(crate) struct Capture {
    bodies: ResponseBodies<(), RequestId>,
    reads: HashMap<RequestId, (BodyRead<()>, SessionId)>,
    pub(crate) media: MediaResponses,
    epoch: Instant,
}

impl Default for Capture {
    fn default() -> Self {
        Self {
            bodies: ResponseBodies::new(BodyLimits::default()),
            reads: HashMap::new(),
            media: MediaResponses::default(),
            epoch: Instant::now(),
        }
    }
}

const NO_DOCUMENT_STATUSES: [u16; 2] = [204, 205];

fn carries_json(kind: ResourceType) -> bool {
    matches!(kind, ResourceType::Fetch | ResourceType::Xhr)
}

fn unencoded_length(response: &Response) -> Option<Integer> {
    let unencoded = response
        .header("content-encoding")
        .is_none_or(|encoding| encoding.trim().eq_ignore_ascii_case("identity"));
    let length = response
        .header("content-length")?
        .trim()
        .parse::<u64>()
        .ok()?;
    unencoded.then(|| Integer::from(length))
}

fn handed_off(response: &Response) -> bool {
    NO_DOCUMENT_STATUSES.contains(&response.status)
        || response
            .header("content-disposition")
            .is_some_and(|disposition| {
                disposition
                    .trim_start()
                    .get(..10)
                    .is_some_and(|kind| kind.eq_ignore_ascii_case("attachment"))
            })
}

impl Capture {
    fn now(&self) -> Duration {
        self.epoch.elapsed()
    }

    pub(crate) fn requested(&mut self, sent: &RequestWillBeSent, session: &SessionId) {
        let now = self.now();
        match sent.kind {
            Some(kind) if carries_json(kind) => {
                self.bodies.started((), sent.request_id.clone(), now);
            }
            Some(ResourceType::Image) => {
                self.media
                    .requested(sent.request_id.clone(), session.clone(), &sent.request.url);
            }
            Some(_) | None => {}
        }
    }

    pub(crate) fn responded(
        &mut self,
        received: &ResponseReceived,
        session: &SessionId,
        main_document: bool,
    ) {
        let now = self.now();
        let response = &received.response;
        let declared = response
            .header("content-type")
            .unwrap_or(&response.mime_type);
        let length = unencoded_length(response);
        let answered = |navigation| Responded {
            url: &response.url,
            declared: Some(declared),
            length: length.as_ref(),
            navigation,
        };
        let kind = received.kind;
        if carries_json(kind) {
            if let Some(read) =
                self.bodies
                    .responded(&(), &received.request_id, answered(false), now)
            {
                let replaced = self
                    .reads
                    .insert(received.request_id.clone(), (read, session.clone()));
                if let Some((replaced, _)) = replaced {
                    self.bodies.finish(replaced, BodyEnd::Lost, now);
                }
            }
        } else if kind == ResourceType::Document && main_document && !handed_off(response) {
            if let Some(read) =
                self.bodies
                    .responded(&(), &received.request_id, answered(true), now)
            {
                self.bodies.finish(read, BodyEnd::Lost, now);
            }
        } else if kind == ResourceType::Image {
            self.media.responded(
                &received.request_id,
                session,
                &response.url,
                response.status,
                response.mime_type.clone(),
            );
        }
    }

    pub(crate) fn served_from_cache(&mut self, request: &RequestId) {
        self.media.served_from_cache(request);
    }

    pub(crate) fn finished(
        &mut self,
        request: &RequestId,
        encoded_data_length: f64,
    ) -> Option<BodyFetch> {
        self.media.ended(request, Ended::Finished);
        self.bodies.request_ended(&(), request, self.now());
        let encoded_bytes = (encoded_data_length.is_finite() && encoded_data_length > 0.0)
            .then(|| encoded_data_length.round() as u64);
        self.reads.remove(request).map(|(read, session)| BodyFetch {
            read,
            session,
            request: request.clone(),
            encoded_bytes,
        })
    }

    pub(crate) fn failed(&mut self, request: &RequestId) {
        let now = self.now();
        self.media.ended(request, Ended::Failed);
        self.bodies.request_ended(&(), request, now);
        if let Some((read, _)) = self.reads.remove(request) {
            self.bodies.finish(read, BodyEnd::Lost, now);
        }
    }

    pub(crate) fn committed(&mut self) {
        self.bodies.navigated(&(), self.now());
    }

    pub(crate) fn fetched(&mut self, read: BodyRead<()>, end: BodyEnd<'_>) {
        self.bodies.finish(read, end, self.now());
    }

    pub(crate) fn socket_created(&mut self, created: &WebSocketCreated) {
        self.bodies
            .socket_opened((), created.request_id.clone(), &created.url);
    }

    pub(crate) fn socket_received(&mut self, received: &WebSocketFrameReceived) {
        self.bodies
            .socket_received(&(), &received.request_id, received.response.size());
    }

    pub(crate) fn settled(&self, wait: &JsonWait) -> bool {
        self.bodies.settled(&(), self.now(), wait.quiet, wait.hold)
    }

    pub(crate) fn captured(&self) -> CapturedJson {
        CapturedJson {
            responses: self
                .bodies
                .captured(&())
                .into_iter()
                .map(|kept| JsonResponse {
                    sequence: kept.sequence as i64,
                    url: kept.url.clone(),
                    size: kept.size as i64,
                    content: Bytes::from(kept.content.clone()),
                })
                .collect(),
            loading: self.bodies.loading(&()) as i64,
            skipped: self.bodies.skipped(&()),
        }
    }
}

#[cfg(test)]
mod tests {
    use betake_cdp::protocol::network::{RequestId, RequestWillBeSent, ResponseReceived};
    use betake_cdp::protocol::target::SessionId;
    use serde_json::{Value, json};

    use super::{Capture, Duration, JsonWait};

    const PATIENT: JsonWait = JsonWait {
        quiet: Duration::ZERO,
        hold: Duration::MAX,
        timeout: Duration::MAX,
    };

    fn session() -> SessionId {
        serde_json::from_value(json!("S1")).unwrap()
    }

    fn request(id: &str) -> RequestId {
        serde_json::from_value(json!(id)).unwrap()
    }

    fn sent(id: &str, kind: &str) -> RequestWillBeSent {
        serde_json::from_value(json!({
            "requestId": id,
            "loaderId": "L1",
            "request": {"url": "https://a.test/data", "method": "GET"},
            "type": kind,
            "timestamp": 0,
        }))
        .unwrap()
    }

    fn received(id: &str, kind: &str, status: u16, headers: Value) -> ResponseReceived {
        serde_json::from_value(json!({
            "requestId": id,
            "type": kind,
            "response": {
                "url": "https://a.test/data",
                "status": status,
                "mimeType": "application/json",
                "headers": headers,
            },
            "timestamp": 0,
        }))
        .unwrap()
    }

    #[test]
    fn a_read_replaced_by_a_second_response_releases_its_slot() {
        let mut capture = Capture::default();
        capture.requested(&sent("R1", "Fetch"), &session());
        let answer = received("R1", "Fetch", 200, json!({}));
        capture.responded(&answer, &session(), false);
        capture.responded(&answer, &session(), false);
        assert_eq!(capture.captured().loading, 1);
        capture.failed(&request("R1"));
        assert_eq!(capture.captured().loading, 0);
        assert!(capture.settled(&PATIENT));
    }

    #[test]
    fn a_request_that_finishes_without_a_response_is_no_longer_loading() {
        let mut capture = Capture::default();
        capture.requested(&sent("R1", "Fetch"), &session());
        assert_eq!(capture.captured().loading, 1);
        assert!(capture.finished(&request("R1"), 0.0).is_none());
        assert_eq!(capture.captured().loading, 0);
    }

    #[tokio::test(start_paused = true)]
    async fn an_answer_settles_once_quiet_and_an_old_request_stops_holding() {
        let wait = JsonWait {
            quiet: Duration::from_millis(150),
            hold: Duration::from_secs(10),
            timeout: Duration::MAX,
        };
        let mut capture = Capture::default();
        assert!(capture.settled(&wait));
        capture.requested(&sent("poll", "Fetch"), &session());
        tokio::time::advance(Duration::from_secs(9)).await;
        capture.requested(&sent("R1", "XHR"), &session());
        tokio::time::advance(Duration::from_secs(1)).await;
        assert!(!capture.settled(&wait));
        capture.failed(&request("R1"));
        assert!(!capture.settled(&wait));
        tokio::time::advance(wait.quiet).await;
        assert!(capture.settled(&wait));
        assert_eq!(capture.captured().loading, 1);
    }

    #[test]
    fn a_body_declared_past_the_limit_is_not_read_unless_it_is_encoded() {
        let mut capture = Capture::default();
        let large = json!({"Content-Length": " 99999999 "});
        capture.responded(&received("R1", "XHR", 200, large), &session(), false);
        assert!(capture.finished(&request("R1"), 0.0).is_none());
        let encoded = json!({"Content-Length": "99999999", "Content-Encoding": "gzip"});
        capture.responded(&received("R2", "XHR", 200, encoded), &session(), false);
        assert!(capture.finished(&request("R2"), 0.0).is_some());
    }

    #[test]
    fn a_main_document_handed_off_to_a_download_is_not_a_navigation() {
        for (status, headers) in [
            (204, json!({})),
            (
                200,
                json!({"Content-Disposition": "Attachment; filename=a.bin"}),
            ),
        ] {
            let mut capture = Capture::default();
            capture.responded(
                &received("D1", "Document", status, headers),
                &session(),
                true,
            );
            capture.committed();
            assert!(capture.settled(&PATIENT));
        }
        let mut capture = Capture::default();
        capture.responded(
            &received("D1", "Document", 200, json!({})),
            &session(),
            true,
        );
        capture.committed();
        assert!(!capture.settled(&PATIENT));
    }
}
