import { request, type Snapshot, type Video } from "../http.ts";
type Row = Video & { queueId: string };
export function useQueue(
    apply: (s: Pick<Snapshot, "queue">) => void,
    notify: (message: string, error?: boolean, action?: { label: string; run: () => void }) => void,
) {
    let tail = Promise.resolve();
    function update(path: string, method: string, body?: object) {
        tail = tail
            .then(async () => {
                const { queue, addedQueueId } = await request<Snapshot & { addedQueueId?: string }>(path, {
                    method,
                    body: JSON.stringify(body),
                });
                apply({ queue });
                if (path === "/api/queue") {
                    const next = body && "playNext" in body && body.playNext;
                    const message = next ? "Playing next" : addedQueueId ? "Added to queue" : "Already queued";
                    notify(
                        message,
                        false,
                        addedQueueId
                            ? {
                                  label: "Undo",
                                  run: () => update("/api/queue/" + encodeURIComponent(addedQueueId), "DELETE"),
                              }
                            : undefined,
                    );
                }
            })
            .catch(e => notify(e.message, true));
        return tail;
    }
    const path = (item: Row) => "/api/queue/" + encodeURIComponent(item.queueId);
    return {
        enqueue: (item: Video, playNext = false) => update("/api/queue", "POST", { ...item, playNext }),
        remove: (item: Row) => update(path(item), "DELETE"),
        move: (item: Row, direction: "up" | "down") => update(path(item) + "/move", "POST", { direction }),
        moveTo: (item: Row, target: string) => update(path(item) + "/move", "POST", { target }),
    };
}
