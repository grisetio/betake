use std::collections::HashMap;
use std::sync::Arc;

use betake_cdp::Page as CdpPage;
use betake_cdp::protocol::dom::{GetFrameOwner, ResolveNode};
use betake_cdp::protocol::page::{FrameId, FrameTree};
use betake_cdp::protocol::runtime::{ExecutionContextId, ObjectGroup, RemoteObjectId};
use betake_cdp::protocol::target::TargetId;
use betake_lab_adapter::{FrameInfo, FrameKey};
use tokio::task::JoinSet;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct World {
    pub(crate) session: TargetId,
    pub(crate) context: ExecutionContextId,
}

#[derive(Debug, Default)]
pub(crate) struct Worlds {
    worlds: HashMap<FrameId, World>,
}

impl Worlds {
    pub(crate) fn get(&self, frame: &FrameId, session: &TargetId) -> Option<ExecutionContextId> {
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

    pub(crate) fn destroyed(&mut self, session: &TargetId, context: ExecutionContextId) {
        self.worlds
            .retain(|_, world| world.session != *session || world.context != context);
    }

    pub(crate) fn cleared(&mut self, session: &TargetId) {
        self.worlds.retain(|_, world| world.session != *session);
    }
}

#[derive(Debug, Default)]
pub(crate) struct Listing {
    pub(crate) frames: Vec<FrameInfo>,
    pub(crate) hosts: HashMap<FrameId, TargetId>,
}

impl Listing {
    pub(crate) fn add_page(&mut self, tree: &FrameTree, host: &TargetId) {
        self.add(tree, host);
    }

    pub(crate) fn add_session(&mut self, tree: &FrameTree, host: &TargetId) {
        if tree.frame.parent_id.is_some() {
            self.add(tree, host);
        }
    }

    fn add(&mut self, tree: &FrameTree, host: &TargetId) {
        let frame = &tree.frame;
        if self.hosts.insert(frame.id.clone(), host.clone()).is_none() {
            self.frames.push(FrameInfo {
                frame: FrameKey::new(frame.id.as_str()),
                parent: frame
                    .parent_id
                    .as_ref()
                    .map(|parent| FrameKey::new(parent.as_str())),
                url: frame.full_url(),
            });
        }
        for child in &tree.child_frames {
            self.add(child, host);
        }
    }
}

#[derive(Debug, Default)]
pub(crate) struct Sessions {
    attached: Vec<(TargetId, Arc<CdpPage>)>,
}

impl Sessions {
    pub(crate) fn add(&mut self, session: Arc<CdpPage>) {
        let target = session.target().clone();
        self.attached.retain(|(known, _)| *known != target);
        self.attached.push((target, session));
    }

    pub(crate) fn remove(&mut self, session: &Arc<CdpPage>) {
        self.attached
            .retain(|(_, known)| !Arc::ptr_eq(known, session));
    }

    pub(crate) fn all(&self) -> Vec<Arc<CdpPage>> {
        self.attached
            .iter()
            .map(|(_, session)| Arc::clone(session))
            .collect()
    }

    pub(crate) fn get(&self, target: &TargetId) -> Option<Arc<CdpPage>> {
        self.attached
            .iter()
            .find(|(known, _)| known == target)
            .map(|(_, session)| Arc::clone(session))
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
    use betake_cdp::protocol::target::TargetId;
    use betake_lab_adapter::FrameKey;
    use serde_json::json;

    use super::{Listing, World, Worlds};

    fn tree(value: serde_json::Value) -> FrameTree {
        serde_json::from_value(value).unwrap()
    }

    fn target(id: &str) -> TargetId {
        serde_json::from_value(json!(id)).unwrap()
    }

    fn frame(id: &str, parent: Option<&str>, url: &str) -> serde_json::Value {
        let mut frame = json!({"id": id, "loaderId": "L", "url": url});
        if let Some(parent) = parent {
            frame["parentId"] = json!(parent);
        }
        frame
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
            &target("top"),
        );
        listing.add_session(
            &tree(json!({
                "frame": frame("remote", Some("same"), "http://other/"),
                "childFrames": [
                    {"frame": frame("nested", Some("remote"), "http://other/nested")},
                ],
            })),
            &target("remote"),
        );
        listing.add_session(
            &tree(json!({"frame": frame("orphan", None, "http://lost/")})),
            &target("orphan"),
        );

        let listed: Vec<(&str, Option<&str>, &str)> = listing
            .frames
            .iter()
            .map(|info| {
                (
                    info.frame.as_str(),
                    info.parent.as_ref().map(FrameKey::as_str),
                    info.url.as_str(),
                )
            })
            .collect();
        assert_eq!(
            vec![
                ("top", None, "http://lab/"),
                ("same", Some("top"), "http://lab/same"),
                ("remote", Some("same"), "http://other/"),
                ("nested", Some("remote"), "http://other/nested"),
            ],
            listed
        );
        assert_eq!(
            Some(&target("remote")),
            listing.hosts.get(&FrameId::new("nested"))
        );
        assert_eq!(
            Some(&target("top")),
            listing.hosts.get(&FrameId::new("same"))
        );
    }

    #[test]
    fn a_world_belongs_to_its_session_and_goes_with_its_context() {
        let page = target("page");
        let remote = target("remote");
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
}
