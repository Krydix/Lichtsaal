//! Pure operations on the shared playback queue. Items are normalized
//! video objects plus a `queueId`.

use serde_json::{Value, json};

use crate::jsutil::js_truthy;

fn has_queue_id(item: &Value, queue_id: &str) -> bool {
    item.get("queueId").and_then(Value::as_str) == Some(queue_id)
}

/// Append a normalized video, assigning it a fresh queue id.
pub fn enqueue(queue: &mut Vec<Value>, mut video: Value) -> String {
    let queue_id = uuid::Uuid::new_v4().to_string();
    video["queueId"] = json!(queue_id);
    queue.push(video);
    queue_id
}

/// The whole queue is saved and sent to every phone with each change.
const LIMIT: usize = 200;

/// Whether the video can be added. One that already waits only moves.
pub fn has_room(queue: &[Value], video: &Value) -> bool {
    queue.len() < LIMIT || queue.iter().any(|row| row["id"] == video["id"])
}

/// Simultaneous adds from different phones must not create duplicates.
/// Only the client that inserted the row gets an id for Undo.
pub fn add(queue: &mut Vec<Value>, video: Value, next: bool) -> Option<String> {
    if let Some(index) = queue.iter().position(|row| row["id"] == video["id"]) {
        if next {
            let mut row = queue.remove(index);
            if let Some(start) = video.get("startSeconds") {
                row["startSeconds"] = start.clone();
            }
            queue.insert(0, row);
        }
        return None;
    }
    let id = enqueue(queue, video);
    if next {
        queue.rotate_right(1);
    }
    Some(id)
}

pub fn remove(queue: &mut Vec<Value>, queue_id: &str) {
    queue.retain(|item| !has_queue_id(item, queue_id));
}

/// Swap an item with its neighbour. "up" moves towards the front; any
/// other direction moves towards the back. Out-of-range moves and unknown
/// ids leave the queue untouched.
pub fn move_item(queue: &mut [Value], queue_id: &str, direction: &str) {
    let Some(index) = queue.iter().position(|item| has_queue_id(item, queue_id)) else { return };
    let next = if direction == "up" { index.checked_sub(1) } else { index.checked_add(1) };
    if let Some(next) = next.filter(|next| *next < queue.len()) {
        queue.swap(index, next);
    }
}

/// Drop onto an existing row. Stable ids make concurrent removals harmless.
pub fn move_to(queue: &mut Vec<Value>, id: &str, target: &str) {
    let index = |id| queue.iter().position(|v| has_queue_id(v, id));
    if let (Some(from), Some(to)) = (index(id), index(target)) {
        let item = queue.remove(from);
        queue.insert(to, item);
    }
}

/// When a queued video starts playing it leaves the queue.
pub fn take_for_playback(queue: &mut Vec<Value>, video: &Value) {
    if let Some(queue_id) = video.get("queueId").filter(|id| js_truthy(Some(id))) {
        queue.retain(|item| item.get("queueId") != Some(queue_id));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn queue_of(titles: &[&str]) -> (Vec<Value>, Vec<String>) {
        let mut queue = Vec::new();
        let ids = titles.iter().map(|title| enqueue(&mut queue, json!({ "id": "abcdefghijk", "title": title }))).collect();
        (queue, ids)
    }

    fn titles(queue: &[Value]) -> Vec<&str> {
        queue.iter().map(|item| item["title"].as_str().unwrap_or("")).collect()
    }

    #[test]
    fn drag_preserves_other_items() {
        let (mut queue, ids) = queue_of(&["a", "b", "c"]);
        move_to(&mut queue, &ids[0], &ids[2]);
        move_to(&mut queue, &ids[1], "missing");
        assert_eq!(titles(&queue), ["b", "c", "a"]);
    }

    #[test]
    fn enqueue_appends_with_unique_ids() {
        let (queue, ids) = queue_of(&["a", "b", "c"]);
        assert_eq!(titles(&queue), ["a", "b", "c"]);
        assert_eq!(queue[1]["queueId"], json!(ids[1]));
        assert!(ids[0] != ids[1] && ids[1] != ids[2]);
        assert_eq!(ids[0].len(), 36);
    }

    #[test]
    fn moves_swap_neighbours_and_clamp_at_the_ends() {
        let (mut queue, ids) = queue_of(&["a", "b", "c"]);
        move_item(&mut queue, &ids[2], "up");
        assert_eq!(titles(&queue), ["a", "c", "b"]);
        move_item(&mut queue, &ids[2], "up");
        assert_eq!(titles(&queue), ["c", "a", "b"]);
        move_item(&mut queue, &ids[2], "up");
        assert_eq!(titles(&queue), ["c", "a", "b"]);
        move_item(&mut queue, &ids[2], "down");
        assert_eq!(titles(&queue), ["a", "c", "b"]);
        // Anything that is not "up" means down, as in the Node server.
        move_item(&mut queue, &ids[2], "sideways");
        assert_eq!(titles(&queue), ["a", "b", "c"]);
        move_item(&mut queue, &ids[2], "down");
        assert_eq!(titles(&queue), ["a", "b", "c"]);
        move_item(&mut queue, "unknown", "up");
        assert_eq!(titles(&queue), ["a", "b", "c"]);
        move_item(&mut [], "unknown", "down");
    }

    #[test]
    fn remove_and_take_for_playback() {
        let (mut queue, ids) = queue_of(&["a", "b", "c"]);
        remove(&mut queue, &ids[1]);
        assert_eq!(titles(&queue), ["a", "c"]);
        remove(&mut queue, "unknown");
        assert_eq!(queue.len(), 2);
        take_for_playback(&mut queue, &json!({ "id": "abcdefghijk" }));
        take_for_playback(&mut queue, &json!({ "id": "abcdefghijk", "queueId": "" }));
        assert_eq!(queue.len(), 2);
        let first = queue[0].clone();
        take_for_playback(&mut queue, &first);
        assert_eq!(titles(&queue), ["c"]);
    }
}
