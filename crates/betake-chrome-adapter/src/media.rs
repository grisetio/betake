use std::collections::{HashMap, VecDeque};

use betake_cdp::protocol::network::RequestId;
use betake_cdp::protocol::target::SessionId;
use betake_core::page_media::MEDIA_RESPONSES_PER_TAB;
use tokio::sync::watch;

const EXPECTED_MEDIA: usize = 16;
pub(crate) const NOT_MODIFIED: u16 = 304;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Ended {
    Finished,
    Failed,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct MediaResponse {
    pub(crate) request: RequestId,
    pub(crate) session: SessionId,
    urls: Vec<String>,
    pub(crate) status: Option<u16>,
    pub(crate) declared: Option<String>,
    pub(crate) cached: bool,
    pub(crate) ended: Option<Ended>,
    sequence: u64,
}

fn unfragmented(url: &str) -> &str {
    url.split_once('#').map_or(url, |(kept, _)| kept)
}

impl MediaResponse {
    fn answers(&self, url: &str) -> bool {
        self.urls.iter().any(|known| known == unfragmented(url))
    }

    pub(crate) fn readable(&self) -> bool {
        self.ended == Some(Ended::Finished)
            && self
                .status
                .is_some_and(|status| (200..300).contains(&status))
    }

    pub(crate) fn revalidated(&self) -> bool {
        self.status == Some(NOT_MODIFIED)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Found {
    Ended(MediaResponse),
    Pending,
    Absent,
}

#[derive(Default)]
pub(crate) struct MediaResponses {
    next: u64,
    tokens: u64,
    loading: HashMap<RequestId, MediaResponse>,
    ended: VecDeque<MediaResponse>,
    expected: VecDeque<(u64, String, u64)>,
    changed: watch::Sender<u64>,
}

impl MediaResponses {
    pub(crate) fn wake(&self) {
        self.touch();
    }

    fn touch(&self) {
        self.changed
            .send_modify(|revision| *revision = revision.wrapping_add(1));
    }

    pub(crate) fn requested(&mut self, request: RequestId, session: SessionId, url: &str) {
        let url = unfragmented(url).to_owned();
        if let Some(known) = self.loading.get_mut(&request) {
            if !known.urls.contains(&url) {
                known.urls.push(url);
            }
            self.touch();
            return;
        }
        let sequence = self.next;
        self.next = self.next.wrapping_add(1);
        self.loading.insert(
            request.clone(),
            MediaResponse {
                request,
                session,
                urls: vec![url],
                status: None,
                declared: None,
                cached: false,
                ended: None,
                sequence,
            },
        );
        self.touch();
    }

    pub(crate) fn responded(
        &mut self,
        request: &RequestId,
        session: &SessionId,
        url: &str,
        status: u16,
        declared: String,
    ) {
        if !self.loading.contains_key(request) {
            self.requested(request.clone(), session.clone(), url);
        }
        if let Some(response) = self.loading.get_mut(request) {
            response.status = Some(status);
            response.declared = Some(declared);
        }
    }

    pub(crate) fn served_from_cache(&mut self, request: &RequestId) {
        if let Some(response) = self.loading.get_mut(request) {
            response.cached = true;
        }
    }

    pub(crate) fn ended(&mut self, request: &RequestId, ended: Ended) {
        let Some(mut response) = self.loading.remove(request) else {
            return;
        };
        response.ended = Some(ended);
        while self.ended.len() >= MEDIA_RESPONSES_PER_TAB {
            self.ended.pop_front();
        }
        self.ended.push_back(response);
        self.touch();
    }

    pub(crate) fn expect(&mut self, url: String) -> u64 {
        let token = self.tokens;
        self.tokens = self.tokens.wrapping_add(1);
        while self.expected.len() >= EXPECTED_MEDIA {
            self.expected.pop_front();
        }
        self.expected
            .push_back((token, unfragmented(&url).to_owned(), self.next));
        token
    }

    pub(crate) fn unexpect(&mut self, token: u64) -> Option<(String, u64)> {
        let index = self
            .expected
            .iter()
            .position(|(expected, _, _)| *expected == token)?;
        self.expected
            .remove(index)
            .map(|(_, url, floor)| (url, floor))
    }

    pub(crate) fn find(&self, url: &str, floor: u64) -> Found {
        let ended = self
            .ended
            .iter()
            .rev()
            .find(|response| response.answers(url) && response.sequence >= floor);
        if let Some(response) = ended {
            return Found::Ended(response.clone());
        }
        if self
            .loading
            .values()
            .any(|response| response.answers(url) && response.sequence >= floor)
        {
            Found::Pending
        } else {
            Found::Absent
        }
    }

    pub(crate) fn readable(&self, url: &str) -> Option<MediaResponse> {
        self.ended
            .iter()
            .rev()
            .find(|response| response.answers(url) && response.readable())
            .cloned()
    }

    pub(crate) fn watch(&self) -> watch::Receiver<u64> {
        self.changed.subscribe()
    }
}

#[cfg(test)]
mod tests {
    use betake_cdp::protocol::network::RequestId;
    use betake_cdp::protocol::target::SessionId;

    use super::{Ended, Found, MediaResponses};

    fn request(index: usize) -> RequestId {
        serde_json::from_value(serde_json::json!(format!("R{index}"))).unwrap()
    }

    fn session() -> SessionId {
        serde_json::from_value(serde_json::json!("S")).unwrap()
    }

    #[test]
    fn an_expected_image_is_found_only_once_it_loads_after_it_was_expected() {
        let mut media = MediaResponses::default();
        let url = "https://a.test/i.png";
        media.requested(request(1), session(), url);
        media.responded(&request(1), &session(), url, 200, "image/png".to_owned());
        media.ended(&request(1), Ended::Finished);
        let token = media.expect(url.to_owned());
        let (expected, floor) = media.unexpect(token).unwrap();
        assert_eq!(
            (expected.as_str(), media.find(url, floor)),
            (url, Found::Absent)
        );
        assert_eq!(media.unexpect(token), None);
        assert!(media.readable(url).is_some());

        media.requested(request(2), session(), url);
        assert_eq!(media.find(url, floor), Found::Pending);
        media.responded(&request(2), &session(), url, 304, "image/png".to_owned());
        media.served_from_cache(&request(2));
        media.ended(&request(2), Ended::Finished);
        let Found::Ended(revalidated) = media.find(url, floor) else {
            panic!("the second load did not end");
        };
        assert_eq!(
            (
                revalidated.revalidated(),
                revalidated.cached,
                revalidated.readable()
            ),
            (true, true, false)
        );
        assert_eq!(
            media.readable(url).map(|found| found.request),
            Some(request(1))
        );
    }

    #[test]
    fn an_image_is_found_by_any_url_of_its_redirects_and_without_its_fragment() {
        let mut media = MediaResponses::default();
        media.requested(request(3), session(), "https://a.test/short.png#top");
        media.requested(request(3), session(), "https://cdn.test/long.png");
        media.responded(
            &request(3),
            &session(),
            "https://cdn.test/long.png",
            200,
            "image/png".to_owned(),
        );
        media.ended(&request(3), Ended::Finished);
        for url in [
            "https://a.test/short.png",
            "https://a.test/short.png#other",
            "https://cdn.test/long.png",
        ] {
            assert_eq!(
                media.readable(url).map(|found| found.request),
                Some(request(3)),
                "{url}"
            );
        }
    }

    #[test]
    fn an_image_response_is_kept_when_its_request_named_no_type() {
        let mut media = MediaResponses::default();
        let token = media.expect("https://a.test/i.png#x".to_owned());
        media.responded(
            &request(4),
            &session(),
            "https://a.test/i.png",
            200,
            "image/png".to_owned(),
        );
        media.ended(&request(4), Ended::Finished);
        let (url, floor) = media.unexpect(token).unwrap();
        let Found::Ended(found) = media.find(&url, floor) else {
            panic!("the untyped image was not kept");
        };
        assert!(found.readable());
    }
}
