use std::collections::HashMap;
use std::sync::Arc;

use betake_lab_adapter::{FrameInfo, FrameKey};
use betake_webkit::protocol::dom::DescribeNode;
use betake_webkit::protocol::network::FrameId;
use betake_webkit::protocol::page::FrameResourceTree;
use betake_webkit::protocol::runtime::{
    Evaluate, ExecutionContextId, GetProperties, ReleaseObjectGroup, RemoteObjectId,
};
use betake_webkit::{Page as WebKitPageHandle, TargetId};
use tokio::task::JoinSet;

const COLLECT_FRAME_OWNERS: &str = r#"(() => {
  const list = [];
  const walk = (root) => {
    for (const el of root.querySelectorAll('iframe, frame')) {
      list.push(el);
    }
    for (const el of root.querySelectorAll('*')) {
      if (el.shadowRoot) {
        walk(el.shadowRoot);
      }
    }
  };
  walk(document);
  return list;
})()"#;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct World {
    pub(crate) context: ExecutionContextId,
    pub(crate) global: Option<RemoteObjectId>,
}

#[derive(Debug, Default)]
pub(crate) struct Worlds {
    worlds: HashMap<(TargetId, FrameId), World>,
}

impl Worlds {
    pub(crate) fn get(&self, target: &TargetId, frame: &FrameId) -> Option<&World> {
        self.worlds.get(&(target.clone(), frame.clone()))
    }

    pub(crate) fn insert(&mut self, target: TargetId, frame: FrameId, context: ExecutionContextId) {
        let key = (target, frame);
        let replace = self
            .worlds
            .get(&key)
            .is_none_or(|existing| existing.context != context);
        if replace {
            self.worlds.insert(
                key,
                World {
                    context,
                    global: None,
                },
            );
        }
    }

    pub(crate) fn set_global(
        &mut self,
        target: &TargetId,
        frame: &FrameId,
        context: ExecutionContextId,
        global: RemoteObjectId,
    ) {
        if let Some(world) = self.worlds.get_mut(&(target.clone(), frame.clone()))
            && world.context == context
        {
            world.global = Some(global);
        }
    }

    pub(crate) fn invalidate(
        &mut self,
        target: &TargetId,
        frame: &FrameId,
        context: ExecutionContextId,
    ) {
        let key = (target.clone(), frame.clone());
        if self
            .worlds
            .get(&key)
            .is_some_and(|world| world.context == context)
        {
            self.worlds.remove(&key);
        }
    }

    pub(crate) fn detached(&mut self, target: &TargetId, frame: &FrameId) {
        self.worlds.remove(&(target.clone(), frame.clone()));
    }

    pub(crate) fn target_cleared(&mut self, target: &TargetId) {
        self.worlds.retain(|(owner, _), _| owner != target);
    }
}

pub(crate) fn flatten_frames(tree: &FrameResourceTree) -> Vec<FrameInfo> {
    let mut frames = Vec::new();
    collect_frames(tree, &mut frames);
    frames
}

fn collect_frames(tree: &FrameResourceTree, out: &mut Vec<FrameInfo>) {
    let frame = &tree.frame;
    out.push(FrameInfo {
        frame: FrameKey::new(&frame.id),
        parent: frame.parent_id.as_deref().map(FrameKey::new),
        url: frame.url.clone(),
    });
    if let Some(children) = &tree.child_frames {
        for child in children {
            collect_frames(child, out);
        }
    }
}

pub(crate) struct OwnerGroup {
    page: Arc<WebKitPageHandle>,
    target: TargetId,
    group: String,
    armed: bool,
}

impl OwnerGroup {
    pub(crate) fn new(page: Arc<WebKitPageHandle>, target: TargetId, group: String) -> Self {
        Self {
            page,
            target,
            group,
            armed: true,
        }
    }

    pub(crate) fn name(&self) -> &str {
        &self.group
    }

    pub(crate) fn disarm(mut self) {
        self.armed = false;
    }

    pub(crate) async fn release(mut self) {
        drop(
            self.page
                .call_on_target(
                    &self.target,
                    ReleaseObjectGroup {
                        object_group: self.group.clone(),
                    },
                )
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
            let page = Arc::clone(&self.page);
            let target = self.target.clone();
            let object_group = self.group.clone();
            handle.spawn(async move {
                drop(
                    page.call_on_target(&target, ReleaseObjectGroup { object_group })
                        .await,
                );
            });
        }
    }
}

pub(crate) async fn owner_objects(
    page: &Arc<WebKitPageHandle>,
    target: &TargetId,
    owners: &[FrameKey],
    context: ExecutionContextId,
    group: &str,
) -> Vec<Option<RemoteObjectId>> {
    let mut objects = vec![None; owners.len()];
    if owners.is_empty() {
        return objects;
    }
    let mut eval = Evaluate::new(COLLECT_FRAME_OWNERS.to_owned());
    eval.context_id = Some(context);
    eval.object_group = Some(group.to_owned());
    eval.return_by_value = Some(false);
    eval.do_not_pause_on_exceptions_and_mute_console = Some(true);
    let Ok(evaluated) = page.call_on_target(target, eval).await else {
        return objects;
    };
    if evaluated.was_thrown == Some(true) {
        return objects;
    }
    let Some(array_id) = evaluated.result.object_id else {
        return objects;
    };
    let mut get_props = GetProperties::new(array_id);
    get_props.own_properties = Some(true);
    let Ok(props) = page.call_on_target(target, get_props).await else {
        return objects;
    };
    let mut elements = Vec::new();
    for descriptor in props.properties {
        if descriptor.name.parse::<usize>().is_ok()
            && let Some(object_id) = descriptor.value.and_then(|value| value.object_id)
        {
            elements.push(object_id);
        }
    }
    if elements.is_empty() {
        return objects;
    }
    let mut describing = JoinSet::new();
    for object_id in elements {
        let page = Arc::clone(page);
        let target = target.clone();
        describing.spawn(async move {
            let content_frame = page
                .call_on_target(
                    &target,
                    DescribeNode {
                        object_id: object_id.clone(),
                    },
                )
                .await
                .ok()
                .and_then(|described| described.content_frame_id);
            (content_frame, object_id)
        });
    }
    while let Some(joined) = describing.join_next().await {
        if let Ok((Some(content_frame), object_id)) = joined {
            for (index, wanted) in owners.iter().enumerate() {
                if wanted.as_str() == content_frame.as_str()
                    && let Some(slot) = objects.get_mut(index)
                {
                    *slot = Some(object_id.clone());
                }
            }
        }
    }
    objects
}

#[cfg(test)]
mod tests {
    use betake_lab_adapter::FrameKey;
    use betake_webkit::TargetId;
    use betake_webkit::protocol::network::FrameId;
    use betake_webkit::protocol::page::FrameResourceTree;
    use betake_webkit::protocol::runtime::{ExecutionContextId, RemoteObjectId};
    use serde_json::json;

    use super::{Worlds, flatten_frames};

    #[test]
    fn flatten_frames_preserves_hierarchy_across_nested_children() {
        let tree: FrameResourceTree = serde_json::from_value(json!({
            "frame": {
                "id": "main",
                "loaderId": "L1",
                "url": "http://127.0.0.1/",
                "securityOrigin": "http://127.0.0.1",
                "mimeType": "text/html"
            },
            "resources": [],
            "childFrames": [
                {
                    "frame": {
                        "id": "child-1",
                        "parentId": "main",
                        "loaderId": "L2",
                        "url": "http://localhost/sub",
                        "securityOrigin": "http://localhost",
                        "mimeType": "text/html"
                    },
                    "resources": [],
                    "childFrames": [
                        {
                            "frame": {
                                "id": "grand-1",
                                "parentId": "child-1",
                                "loaderId": "L3",
                                "url": "http://localhost/deep",
                                "securityOrigin": "http://localhost",
                                "mimeType": "text/html"
                            },
                            "resources": []
                        }
                    ]
                }
            ]
        }))
        .unwrap();
        let listed = flatten_frames(&tree);
        let summary: Vec<(&str, Option<&str>, &str)> = listed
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
            summary,
            vec![
                ("main", None, "http://127.0.0.1/"),
                ("child-1", Some("main"), "http://localhost/sub"),
                ("grand-1", Some("child-1"), "http://localhost/deep"),
            ]
        );
    }

    #[test]
    fn worlds_are_scoped_to_their_target_so_swaps_keep_the_new_targets_world() {
        let mut worlds = Worlds::default();
        let old = TargetId::new("t-1");
        let new = TargetId::new("t-2");
        let frame = FrameId("f-1".to_owned());
        worlds.insert(old.clone(), frame.clone(), ExecutionContextId(2));
        worlds.set_global(
            &old,
            &frame,
            ExecutionContextId(2),
            RemoteObjectId("g-old".to_owned()),
        );
        worlds.insert(new.clone(), frame.clone(), ExecutionContextId(2));
        worlds.target_cleared(&old);

        assert!(worlds.get(&old, &frame).is_none());
        let kept = worlds.get(&new, &frame).unwrap();
        assert_eq!(kept.context, ExecutionContextId(2));
        assert_eq!(kept.global, None);
    }
}
