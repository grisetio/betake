use std::collections::HashMap;

use betake_adapter_protocol::Bytes;
use betake_adapter_protocol::types::JsonResponse;
use betake_cdp::protocol::network::{RequestId, RequestWillBeSent, ResourceType, ResponseReceived};
use betake_cdp::protocol::target::SessionId;
use betake_lab_adapter::CapturedJson;
use betake_page_data::response_bodies::{BodyLimits, BodyRead, Responded, ResponseBodies};
use tokio::time::Instant;

use crate::media::{Ended, MediaResponses};

pub(crate) struct BodyFetch {
    pub(crate) read: BodyRead<()>,
    pub(crate) session: SessionId,
    pub(crate) request: RequestId,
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

fn carries_json(kind: ResourceType) -> bool {
    matches!(kind, ResourceType::Fetch | ResourceType::Xhr)
}

impl Capture {
    pub(crate) fn requested(&mut self, sent: &RequestWillBeSent, session: &SessionId) {
        match sent.kind {
            Some(kind) if carries_json(kind) => {
                self.bodies.started((), sent.request_id.clone());
            }
            Some(ResourceType::Image) => self.media.requested(
                sent.request_id.clone(),
                session.clone(),
                sent.request.url.clone(),
            ),
            Some(_) | None => {}
        }
    }

    pub(crate) fn responded(
        &mut self,
        received: &ResponseReceived,
        session: &SessionId,
        main_document: bool,
    ) {
        let response = &received.response;
        let declared = response
            .header("content-type")
            .unwrap_or(&response.mime_type);
        let answered = |navigation| Responded {
            url: &response.url,
            declared: Some(declared),
            length: None,
            navigation,
        };
        let kind = received.kind;
        if carries_json(kind) {
            if let Some(read) = self
                .bodies
                .responded(&(), &received.request_id, answered(false))
            {
                self.reads
                    .insert(received.request_id.clone(), (read, session.clone()));
            }
        } else if kind == ResourceType::Document && main_document {
            if let Some(read) = self
                .bodies
                .responded(&(), &received.request_id, answered(true))
            {
                self.bodies.finish(read, None);
            }
        } else if kind == ResourceType::Image {
            self.media.responded(
                &received.request_id,
                response.status,
                response.mime_type.clone(),
            );
        }
    }

    pub(crate) fn served_from_cache(&mut self, request: &RequestId) {
        self.media.served_from_cache(request);
    }

    pub(crate) fn finished(&mut self, request: &RequestId) -> Option<BodyFetch> {
        self.media.ended(request, Ended::Finished);
        self.reads.remove(request).map(|(read, session)| BodyFetch {
            read,
            session,
            request: request.clone(),
        })
    }

    pub(crate) fn failed(&mut self, request: &RequestId) {
        self.media.ended(request, Ended::Failed);
        self.bodies.request_ended(&(), request);
        if let Some((read, _)) = self.reads.remove(request) {
            self.bodies.finish(read, None);
        }
    }

    pub(crate) fn committed(&mut self) {
        self.bodies.navigated(&(), self.epoch.elapsed());
    }

    pub(crate) fn fetched(&mut self, read: BodyRead<()>, body: Option<&[u8]>) {
        self.bodies.finish(read, body);
    }

    pub(crate) fn settled(&self) -> bool {
        self.bodies.settled(&(), self.epoch.elapsed())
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
        }
    }
}
