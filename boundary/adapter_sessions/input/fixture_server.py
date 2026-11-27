from __future__ import annotations

import argparse
import http.server
import signal
import sys
import threading
from typing import Any

ITEMS = "".join(f"<li>Item {number}</li>" for number in range(1, 41))

PAGE = f"""<!doctype html>
<meta charset="utf-8">
<title>start</title>
<style>
body {{ margin: 0; font: 16px sans-serif; }}
section {{ margin: 12px; }}
#wrap {{ position: relative; display: inline-block; }}
#overlay {{ position: absolute; inset: -4px; background: rgba(0, 0, 0, 0.3); }}
#list {{ height: 120px; width: 200px; overflow: auto; border: 1px solid; margin: 0; }}
#list li {{ height: 24px; }}
#spacer {{ height: 700px; }}
.pad {{ display: inline-block; width: 80px; height: 60px; margin-right: 120px; }}
#source {{ background: #8cf; }}
#target {{ background: #fc8; }}
</style>
<section><button id="go">Go</button></section>
<section><span id="wrap"><button id="under">Under</button><div id="overlay"></div></span></section>
<section><label><input type="checkbox" id="agree"> Agree</label></section>
<section><label>Name <input id="name"></label></section>
<section><label>Fruit <select id="fruit"><option>Apple</option><option>Apricot</option><option>Avocado</option></select></label></section>
<div id="spacer"></div>
<section><ul id="list" aria-label="Items">{ITEMS}</ul></section>
<section><div class="pad" id="source" role="button" aria-label="Source">Source</div><div class="pad" id="target" role="button" aria-label="Target">Target</div></section>
<script>
const state = {{go: 0, under: 0, agree: false, name: "", enter: 0, fruit: "Apple", list: 0, drop: "none"}};
const show = () => {{
  document.title = Object.entries(state).map(([key, value]) => key + "=" + value).join(" ");
}};
const byId = (id) => document.getElementById(id);
byId("go").addEventListener("click", () => {{ state.go += 1; show(); }});
byId("under").addEventListener("click", () => {{ state.under += 1; show(); }});
byId("agree").addEventListener("change", (event) => {{ state.agree = event.target.checked; show(); }});
byId("name").addEventListener("input", (event) => {{ state.name = event.target.value; show(); }});
byId("name").addEventListener("keydown", (event) => {{ if (event.key === "Enter") {{ state.enter += 1; show(); }} }});
byId("fruit").addEventListener("change", (event) => {{ state.fruit = event.target.value; show(); }});
byId("list").addEventListener("scroll", (event) => {{ state.list = Math.round(event.target.scrollTop); show(); }});
let dragging = false;
byId("source").addEventListener("pointerdown", () => {{ dragging = true; state.drop = "held"; show(); }});
document.addEventListener("pointerup", (event) => {{
  if (!dragging) return;
  dragging = false;
  const box = byId("target").getBoundingClientRect();
  const inside = event.clientX >= box.left && event.clientX <= box.right
    && event.clientY >= box.top && event.clientY <= box.bottom;
  state.drop = inside ? "target" : "missed";
  show();
}});
show();
</script>
""".encode()


class ReusableHTTPServer(http.server.ThreadingHTTPServer):
    allow_reuse_address = True


class Handler(http.server.BaseHTTPRequestHandler):
    def log_message(self, format: str, *args: Any) -> None:
        pass

    def do_GET(self) -> None:
        if self.path != "/input":
            self.send_response(404)
            self.send_header("Content-Length", "0")
            self.end_headers()
            return
        self.send_response(200)
        self.send_header("Content-Type", "text/html; charset=utf-8")
        self.send_header("Content-Length", str(len(PAGE)))
        self.end_headers()
        self.wfile.write(PAGE)


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--http-port", type=int, default=18697)
    args = parser.parse_args()

    stop = threading.Event()
    httpd = ReusableHTTPServer(("127.0.0.1", args.http_port), Handler)
    thread = threading.Thread(target=httpd.serve_forever, daemon=True)
    thread.start()

    def handle_signal(_signum: int, _frame: Any) -> None:
        stop.set()

    signal.signal(signal.SIGTERM, handle_signal)
    signal.signal(signal.SIGINT, handle_signal)

    sys.stdout.write("ready\n")
    sys.stdout.flush()

    try:
        while not stop.is_set():
            stop.wait(0.2)
    finally:
        httpd.shutdown()
        httpd.server_close()
        thread.join(2)
    return 0


if __name__ == "__main__":
    sys.exit(main())
