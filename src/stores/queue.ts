import { request, type Snapshot, type Video } from "../http.ts";
type Row = Video & { queueId: string };
export function useQueue(
    apply: (s: Pick<Snapshot, "queue">) => void,
    notify: (message: string, error?: boolean) => void,
) {
    let tail = Promise.resolve();
    function update(path: string, method: string, body?: object) {
        tail = tail
            .then(async () => {
                const { queue } = await request<Snapshot>(path, { method, body: JSON.stringify(body) });
                apply({ queue });
                if (path === "/api/queue") notify("Added to queue");
            })
            .catch(e => notify(e.message, true));
        return tail;
    }
    const path = (item: Row) => "/api/queue/" + encodeURIComponent(item.queueId);
    return {
        enqueue: (item: Video) => update("/api/queue", "POST", item),
        remove: (item: Row) => update(path(item), "DELETE"),
        move: (item: Row, direction: "up" | "down") => update(path(item) + "/move", "POST", { direction }),
        moveTo: (item: Row, target: string) => update(path(item) + "/move", "POST", { target }),
    };
}
