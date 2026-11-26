import json
import os
import sys
import time

pinned, scenario, log_path = sys.argv[1:4]
commands = os.fdopen(3, "rb", 0)
replies = os.fdopen(4, "wb", 0)
log = open(log_path, "a", buffering=1)

targets = {}
sessions = {}
counts = {"contexts": 0, "targets": 0, "loaders": 0, "closes": 0, "reloads": 0}


def send(message):
    replies.write(json.dumps(message).encode() + b"\0")


def emit(method, params, session=None):
    message = {"method": method, "params": params}
    if session is not None:
        message["sessionId"] = session
    send(message)


def answer(message, result):
    reply = {"id": message["id"], "result": result}
    if "sessionId" in message:
        reply["sessionId"] = message["sessionId"]
    send(reply)


def refuse(message, text):
    reply = {"id": message["id"], "error": {"code": -32000, "message": text}}
    if "sessionId" in message:
        reply["sessionId"] = message["sessionId"]
    send(reply)


def next_count(name):
    counts[name] += 1
    return counts[name]


def info(target_id):
    target = targets[target_id]
    described = {
        "targetId": target_id,
        "type": "page",
        "title": target["title"],
        "url": target["url"],
        "attached": True,
        "browserContextId": target["context"],
    }
    if target["opener"] is not None:
        described["openerId"] = target["opener"]
    return described


def create(context, opener=None):
    number = next_count("targets")
    target_id = f"T{number}"
    session = f"S{number}"
    targets[target_id] = {
        "context": context,
        "session": session,
        "frame": f"F{number}",
        "loader": f"L{number}-initial",
        "url": "about:blank",
        "title": "",
        "opener": opener,
    }
    sessions[session] = target_id
    emit("Target.targetCreated", {"targetInfo": info(target_id)})
    emit(
        "Target.attachedToTarget",
        {"sessionId": session, "targetInfo": info(target_id), "waitingForDebugger": True},
    )
    return target_id


def destroy(target_id):
    target = targets.pop(target_id)
    sessions.pop(target["session"], None)
    emit("Target.detachedFromTarget", {"sessionId": target["session"], "targetId": target_id})
    emit("Target.targetDestroyed", {"targetId": target_id})


def load(target_id, title):
    target = targets[target_id]
    target["loader"] = f"L{next_count('loaders')}"
    target["title"] = title
    session = target["session"]
    frame = {"id": target["frame"], "loaderId": target["loader"], "url": target["url"]}
    emit("Page.frameNavigated", {"frame": frame, "type": "Navigation"}, session)
    emit(
        "Page.lifecycleEvent",
        {
            "frameId": target["frame"],
            "loaderId": target["loader"],
            "name": "DOMContentLoaded",
            "timestamp": 1,
        },
        session,
    )


def close_target(message, target_id):
    closes = next_count("closes")
    if target_id not in targets:
        refuse(message, "No target with given id found")
        return
    if scenario == "close-stalls-once" and closes == 1:
        return
    if scenario == "popup-while-closing" and closes == 1:
        create(targets[target_id]["context"], opener=target_id)
    answer(message, {"success": True})
    destroy(target_id)


def browser_command(message, method, params):
    if method == "Browser.getVersion":
        answer(
            message,
            {
                "protocolVersion": "1.3",
                "product": f"Chrome/{pinned}",
                "revision": "scripted",
                "userAgent": "",
                "jsVersion": "",
            },
        )
    elif method == "Target.createBrowserContext":
        answer(message, {"browserContextId": f"C{next_count('contexts')}"})
    elif method == "Target.createTarget":
        target_id = create(params["browserContextId"])
        answer(message, {"targetId": target_id})
    elif method == "Target.closeTarget":
        close_target(message, params["targetId"])
    elif method == "Target.disposeBrowserContext":
        doomed = [t for t, v in targets.items() if v["context"] == params["browserContextId"]]
        for target_id in doomed:
            destroy(target_id)
        answer(message, {})
    elif method == "Browser.close":
        answer(message, {})
        sys.exit(0)
    else:
        answer(message, {})


def reload(message, target_id):
    reloads = next_count("reloads")
    if reloads == 1:
        time.sleep(0.3)
        if scenario == "first-reload-refused":
            refuse(message, "reload refused")
            return
    answer(message, {})
    load(target_id, f"Reload {reloads}")


def page_command(message, method):
    target_id = sessions.get(message["sessionId"])
    if target_id is None:
        refuse(message, "Session with given id not found")
        return
    target = targets[target_id]
    if method == "Page.getFrameTree":
        frame = {"id": target["frame"], "loaderId": target["loader"], "url": target["url"]}
        answer(message, {"frameTree": {"frame": frame}})
    elif method == "Page.getNavigationHistory":
        entry = {"id": 1, "url": target["url"], "title": target["title"]}
        answer(message, {"currentIndex": 0, "entries": [entry]})
    elif method == "Runtime.evaluate":
        answer(message, {"result": {"type": "string", "value": target["title"]}})
    elif method == "Page.reload":
        reload(message, target_id)
    else:
        answer(message, {})


buffered = bytearray()
while True:
    chunk = commands.read(65536)
    if not chunk:
        break
    buffered.extend(chunk)
    while b"\0" in buffered:
        end = buffered.index(0)
        message = json.loads(buffered[:end].decode())
        del buffered[: end + 1]
        method = message["method"]
        params = message.get("params", {})
        log.write(json.dumps({"method": method, "params": params}) + "\n")
        if "sessionId" in message:
            page_command(message, method)
        else:
            browser_command(message, method, params)
