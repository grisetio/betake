use std::collections::HashMap;
use std::sync::Arc;

use betake_cdp::Page as CdpPage;
use betake_cdp::protocol::dom::{GetFrameOwner, ResolveNode};
use betake_cdp::protocol::page::{FrameId, FrameTree};
use betake_cdp::protocol::runtime::{
    ExecutionContextId, ObjectGroup, ReleaseObjectGroup, RemoteObjectId,
};
use betake_cdp::protocol::target::SessionId;
use betake_lab_adapter::{FrameInfo, FrameKey};
use tokio::task::JoinSet;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct World {
    pub(crate) session: SessionId,
    pub(crate) context: ExecutionContextId,
}

#[derive(Debug, Default)]
pub(crate) struct Worlds {
    worlds: HashMap<FrameId, World>,
}

impl Worlds {
    pub(crate) fn get(&self, frame: &FrameId, session: &SessionId) -> Option<ExecutionContextId> {
        self.worlds
            .get(frame)
            .filter(|world| world.session == *session)
            .map(|world| world.context)
    }

    pub(crate) fn insert(&mut self, frame: FrameId, world: World) {
        self.worlds.insert(frame, world);
    }

    pub(crate) fn navigated(&mut self, frame: &FrameId) {
        self.worlds.remove(frame);
    }

    pub(crate) fn destroyed(&mut self, session: &SessionId, context: ExecutionContextId) {
        self.worlds
            .retain(|_, world| world.session != *session || world.context != context);
    }

    pub(crate) fn cleared(&mut self, session: &SessionId) {
        self.worlds.retain(|_, world| world.session != *session);
    }
}

#[derive(Debug, Default)]
pub(crate) struct Listing {
    pub(crate) frames: Vec<FrameInfo>,
    pub(crate) hosts: HashMap<FrameId, SessionId>,
}

impl Listing {
    pub(crate) fn add_page(&mut self, tree: &FrameTree, host: &SessionId) {
        self.add(tree, host);
    }

    pub(crate) fn add_session(&mut self, tree: &FrameTree, host: &SessionId) {
        if tree.frame.parent_id.is_some() {
            self.add(tree, host);
        }
    }

    fn add(&mut self, tree: &FrameTree, host: &SessionId) {
        let frame = &tree.frame;
        let info = FrameInfo {
            frame: FrameKey::new(frame.id.as_str()),
            parent: frame
                .parent_id
                .as_ref()
                .map(|parent| FrameKey::new(parent.as_str())),
            url: frame.full_url(),
        };
        let known = self
            .hosts
            .insert(frame.id.clone(), host.clone())
            .and_then(|_| {
                self.frames
                    .iter_mut()
                    .find(|known| known.frame == info.frame)
            });
        match known {
            Some(known) => *known = info,
            None => self.frames.push(info),
        }
        for child in &tree.child_frames {
            self.add(child, host);
        }
    }
}

#[derive(Debug, Default)]
pub(crate) struct Sessions {
    attached: Vec<Arc<CdpPage>>,
}

impl Sessions {
    pub(crate) fn add(&mut self, session: Arc<CdpPage>) {
        self.attached
            .retain(|known| known.session() != session.session());
        self.attached.push(session);
    }

    pub(crate) fn remove(&mut self, session: &SessionId) {
        self.attached.retain(|known| known.session() != session);
    }

    pub(crate) fn all(&self) -> Vec<Arc<CdpPage>> {
        self.attached.iter().map(Arc::clone).collect()
    }

    pub(crate) fn get(&self, session: &SessionId) -> Option<Arc<CdpPage>> {
        self.attached
            .iter()
            .find(|known| known.session() == session)
            .map(Arc::clone)
    }
}

pub(crate) struct OwnerGroup {
    session: Arc<CdpPage>,
    group: ObjectGroup,
    armed: bool,
}

impl OwnerGroup {
    pub(crate) fn new(session: Arc<CdpPage>, group: ObjectGroup) -> Self {
        Self {
            session,
            group,
            armed: true,
        }
    }

    pub(crate) fn group(&self) -> &ObjectGroup {
        &self.group
    }

    pub(crate) fn disarm(mut self) {
        self.armed = false;
    }

    pub(crate) async fn release(mut self) {
        drop(
            self.session
                .call(ReleaseObjectGroup {
                    object_group: self.group.clone(),
                })
                .await,
        );
        self.armed = false;
    }
}

impl Drop for OwnerGroup {
    fn drop(&mut self) {
        if !self.armed {
            return;
        }
        if let Ok(handle) = tokio::runtime::Handle::try_current() {
            let session = Arc::clone(&self.session);
            let object_group = self.group.clone();
            handle.spawn(async move {
                drop(session.call(ReleaseObjectGroup { object_group }).await);
            });
        }
    }
}

async fn owner_object(
    session: Arc<CdpPage>,
    frame: FrameId,
    context: ExecutionContextId,
    group: ObjectGroup,
) -> Option<RemoteObjectId> {
    let owner = session.call(GetFrameOwner { frame_id: frame }).await.ok()?;
    session
        .call(ResolveNode {
            backend_node_id: owner.backend_node_id,
            execution_context_id: context,
            object_group: group,
        })
        .await
        .ok()?
        .object
        .object_id
}

pub(crate) async fn owner_objects(
    session: &Arc<CdpPage>,
    owners: &[FrameKey],
    context: ExecutionContextId,
    group: &ObjectGroup,
) -> Vec<Option<RemoteObjectId>> {
    let mut resolving = JoinSet::new();
    for (index, owner) in owners.iter().enumerate() {
        let resolved = owner_object(
            Arc::clone(session),
            FrameId::new(owner.as_str()),
            context,
            group.clone(),
        );
        resolving.spawn(async move { (index, resolved.await) });
    }
    let mut objects = vec![None; owners.len()];
    while let Some(joined) = resolving.join_next().await {
        if let Ok((index, Some(object))) = joined
            && let Some(slot) = objects.get_mut(index)
        {
            *slot = Some(object);
        }
    }
    objects
}

#[cfg(test)]
mod tests {
    use betake_cdp::protocol::page::{FrameId, FrameTree};
    use betake_cdp::protocol::target::SessionId;
    use betake_lab_adapter::FrameKey;
    use serde_json::json;

    use super::{Listing, World, Worlds};

    fn tree(value: serde_json::Value) -> FrameTree {
        serde_json::from_value(value).unwrap()
    }

    fn session(id: &str) -> SessionId {
        serde_json::from_value(json!(id)).unwrap()
    }

    fn frame(id: &str, parent: Option<&str>, url: &str) -> serde_json::Value {
        let mut frame = json!({"id": id, "loaderId": "L", "url": url});
        if let Some(parent) = parent {
            frame["parentId"] = json!(parent);
        }
        frame
    }

    fn listed(listing: &Listing) -> Vec<(&str, Option<&str>, &str)> {
        listing
            .frames
            .iter()
            .map(|info| {
                (
                    info.frame.as_str(),
                    info.parent.as_ref().map(FrameKey::as_str),
                    info.url.as_str(),
                )
            })
            .collect()
    }

    #[test]
    fn a_cross_origin_frames_tree_joins_the_pages_under_its_parent_and_names_its_session() {
        let mut listing = Listing::default();
        listing.add_page(
            &tree(json!({
                "frame": frame("top", None, "http://lab/"),
                "childFrames": [
                    {"frame": frame("same", Some("top"), "http://lab/same")},
                ],
            })),
            &session("page"),
        );
        listing.add_session(
            &tree(json!({
                "frame": frame("remote", Some("same"), "http://other/"),
                "childFrames": [
                    {"frame": frame("nested", Some("remote"), "http://other/nested")},
                ],
            })),
            &session("remote"),
        );
        listing.add_session(
            &tree(json!({"frame": frame("orphan", None, "http://lost/")})),
            &session("orphan"),
        );

        assert_eq!(
            vec![
                ("top", None, "http://lab/"),
                ("same", Some("top"), "http://lab/same"),
                ("remote", Some("same"), "http://other/"),
                ("nested", Some("remote"), "http://other/nested"),
            ],
            listed(&listing)
        );
        assert_eq!(
            Some(&session("remote")),
            listing.hosts.get(&FrameId::new("nested"))
        );
        assert_eq!(
            Some(&session("page")),
            listing.hosts.get(&FrameId::new("same"))
        );
    }

    #[test]
    fn a_world_belongs_to_its_session_and_goes_with_its_context() {
        let page = session("page");
        let remote = session("remote");
        let context = |id: i64| serde_json::from_value(json!(id)).unwrap();
        let mut worlds = Worlds::default();
        worlds.insert(
            FrameId::new("top"),
            World {
                session: page.clone(),
                context: context(3),
            },
        );
        worlds.insert(
            FrameId::new("remote"),
            World {
                session: remote.clone(),
                context: context(3),
            },
        );

        assert_eq!(None, worlds.get(&FrameId::new("remote"), &page));
        worlds.destroyed(&remote, context(3));
        assert_eq!(None, worlds.get(&FrameId::new("remote"), &remote));
        assert_eq!(Some(context(3)), worlds.get(&FrameId::new("top"), &page));
        worlds.cleared(&page);
        assert_eq!(None, worlds.get(&FrameId::new("top"), &page));
    }

    #[test]
    fn a_frame_swapped_to_a_new_process_keeps_its_new_sessions_world_and_host_when_the_old_one_goes()
     {
        let swapped = tree(json!({"frame": frame("remote", Some("top"), "http://other/next")}));
        let old = session("old");
        let new = session("new");
        let context = |id: i64| serde_json::from_value(json!(id)).unwrap();
        let mut listing = Listing::default();
        listing.add_page(
            &tree(json!({"frame": frame("top", None, "http://lab/")})),
            &session("page"),
        );
        listing.add_session(
            &tree(json!({"frame": frame("remote", Some("top"), "http://other/")})),
            &old,
        );
        listing.add_session(&swapped, &new);
        let mut worlds = Worlds::default();
        worlds.insert(
            FrameId::new("remote"),
            World {
                session: old.clone(),
                context: context(4),
            },
        );
        worlds.insert(
            FrameId::new("remote"),
            World {
                session: new.clone(),
                context: context(4),
            },
        );

        worlds.destroyed(&old, context(4));
        worlds.cleared(&old);

        assert_eq!(
            vec![
                ("top", None, "http://lab/"),
                ("remote", Some("top"), "http://other/next"),
            ],
            listed(&listing)
        );
        assert_eq!(Some(&new), listing.hosts.get(&FrameId::new("remote")));
        assert_eq!(Some(context(4)), worlds.get(&FrameId::new("remote"), &new));
        assert_eq!(None, worlds.get(&FrameId::new("remote"), &old));
    }
}
