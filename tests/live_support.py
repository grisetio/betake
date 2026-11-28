from __future__ import annotations

import json
import os
import pwd
import re
import shutil
import signal
import socket
import sqlite3
import subprocess
import tempfile
import threading
import time
from collections.abc import Mapping
from contextlib import closing
from functools import partial
from http.server import (
    BaseHTTPRequestHandler,
    SimpleHTTPRequestHandler,
    ThreadingHTTPServer,
)
from pathlib import Path
from types import TracebackType
from typing import ClassVar, Self, TypedDict, cast
from urllib.parse import ParseResult, parse_qs, quote, urlparse

from tests.broker_client import (
    project_cli,
    tell_harness,
)
from tests.live_engines import (
    ADAPTER_COMMAND_ENV,
    BROKER_BIN_ENV,
    BROWSER_DIR_ENVS,
    BrowsingSettings,
    Engine,
    LiveEngineCase,
    PublicTarget,
    browser_output_dir,
    declaration_of,
    kill_browsers_launched_under,
    launch_prefs,
    release_tree_acls,
    shared_app_copy_for,
)
from tests.machine_identity_fixtures import SYNTHETIC_IDENTITY

BROWSER_TIMEOUT = "120s"
BROWSER_TIMEOUT_SECONDS = 120.0
START_BROWSER_ENV = "BETAKE_START_BROWSER"
PROCESS_TIMEOUT = 180.0
BROKER_ENGINE_ENV = "BETAKE_BROKER_ENGINE"
ISOLATED_TEST_ROOT_ENV = "BETAKE_ISOLATED_TEST_ROOT"
RELEASE_LINE_ENV = "BETAKE_FIREFOX_RELEASE_LINE"
PRIVATE_BROWSER_IDLE_STOP_SECONDS = 60
END_SESSION_OPERATION = "harness.end_session"
CHECK_BROWSER_OPERATION = "harness.check_browser"
SYSTEM_TEMPORARY_DIR = Path("/tmp")
HARNESS_TEMPORARY_PREFIX = "betake-live-"
BROKER_READY_SECONDS = 30.0
BROKER_STOP_SECONDS = 60.0
BROKER_LOG_TAIL_BYTES = 4000
JOURNAL_NAME = Path("journal") / "operational-journal.sqlite3"
TURNSTILE_FRAME_PATH = (
    "/cdn-cgi/challenge-platform/h/b/turnstile/if/ov2/av0/rcv0/0/fixture/"
    "3x00000000000000000000FF/light/fbE/normal/auto/"
)
TURNSTILE_FRAME_DOCUMENT = (
    '<html><body style="margin:0"><div id="widget"></div><script>'
    "const next=new URLSearchParams(location.search).get('next');"
    "const shadow=document.getElementById('widget').attachShadow({mode:'closed'});"
    "const panel='<div style=\"box-sizing:border-box;height:65px;"
    "border:1px solid #ccc;display:flex;align-items:center\">';"
    'shadow.innerHTML=panel+\'<span style="margin-left:16px">'
    "Verifying...</span></div>';"
    "setTimeout(function(){"
    "shadow.innerHTML=panel+'<label style=\"display:flex;align-items:center;"
    'margin-left:16px"><input type="checkbox" style="width:24px;'
    "height:24px;margin:0\"><span>Verify you are human</span></label></div>';"
    "shadow.querySelector('input').addEventListener('change',function(){"
    "fetch('/challenge/turnstile-clicked').finally(function(){"
    "if(next){window.top.location.href=next;}});});},400);"
    "</script></body></html>"
)
RELEASED_SCRIPT = (
    "function released(name,then){const start=()=>{const signal=new Image();"
    "signal.onload=then;signal.src='/release?name='+encodeURIComponent(name);};"
    "if(document.readyState==='complete'){start();}"
    "else{addEventListener('load',start,{once:true});}}"
)
RELEASE_IMAGE = (
    b"GIF89a\x01\x00\x01\x00\x80\x00\x00\x00\x00\x00\xff\xff\xff"
    b"!\xf9\x04\x01\x00\x00\x00\x00,\x00\x00\x00\x00\x01\x00\x01\x00"
    b"\x00\x02\x02D\x01\x00;"
)


def snapshot_ref(snapshot_content: str, needle: str) -> str:

    for line in snapshot_content.splitlines():
        if needle in line:
            match = re.search(r"\[ref=(e\d+)\]", line)
            if match is not None:
                return match.group(1)
    raise AssertionError(f"no ref found for {needle!r} in {snapshot_content!r}")


MARKUP_TITLE = "Fixture Title"
DEFERRED_TITLE = "Fixture Title From Script"
TITLE_PAGES: Mapping[str, str] = {
    "markup": f"<title>{MARKUP_TITLE}</title>",
    "untitled": "",
    "empty": "<title></title>",
    "deferred": (
        f'<title>{MARKUP_TITLE}</title><script defer src="deferred-title.js"></script>'
    ),
}


class QuietHandler(SimpleHTTPRequestHandler):
    def log_message(self, format: str, *args: object) -> None:
        pass


class FixturePages:
    def __init__(self, root: Path) -> None:
        self._input_event_condition = threading.Condition()
        self._input_event_log: list[str] = []
        self._mutation_event_condition = threading.Condition()
        self._mutation_event_log: list[str] = []
        self._release_condition = threading.Condition()
        self._released: set[str] = set()
        self._closed = False
        self._challenge_lock = threading.Lock()
        self._challenge_requests: list[str] = []
        pages = root / "fixture-pages"
        pages.mkdir()
        frame_pages = pages / "frame-local"
        frame_pages.mkdir()
        (pages / "index.html").write_text(
            "<html><head><title>Fixture Index</title></head>"
            "<body><h1>index</h1><p>before frame</p>"
            '<iframe src="child.html"></iframe>'
            '<p>after frame</p><a href="next.html">next</a></body></html>',
            encoding="utf-8",
        )
        (pages / "child.html").write_text(
            "<html><body><p>child frame</p></body></html>",
            encoding="utf-8",
        )
        (pages / "linker.html").write_text(
            "<html><head><title>Fixture Linker</title></head>"
            '<body><a href="next.html">Go next</a></body></html>',
            encoding="utf-8",
        )
        (pages / "url-links.html").write_text(
            "<html><body>"
            '<a href="next.html">Top relative</a>'
            '<div role="link">No destination</div>'
            '<iframe src="frame-local/url-links-frame.html"></iframe>'
            "</body></html>",
            encoding="utf-8",
        )
        (frame_pages / "url-links-frame.html").write_text(
            '<html><body><a href="frame-target.html">Frame relative</a></body></html>',
            encoding="utf-8",
        )
        (frame_pages / "frame-target.html").write_text(
            "<html><body><p>frame target</p></body></html>",
            encoding="utf-8",
        )
        (pages / "next.html").write_text(
            "<html><head><title>Fixture Next</title></head>"
            "<body><h1>next</h1></body></html>",
            encoding="utf-8",
        )
        (pages / "profile-state.html").write_text(
            "<html><head><title>Profile State</title></head><body>"
            '<p id="status">loading</p><script>'
            "const prior=localStorage.getItem('betake-auth-state');"
            "if(prior===null){"
            "localStorage.setItem('betake-auth-state','stored');"
            "document.cookie='betake_auth=stored; Max-Age=86400; SameSite=Lax';"
            "document.getElementById('status').textContent='profile state seeded';"
            "}else{document.getElementById('status').textContent="
            "document.cookie.includes('betake_auth=stored')?"
            "'profile state restored':'profile cookie missing';}"
            "</script></body></html>",
            encoding="utf-8",
        )
        (pages / "rich.html").write_text(
            "<html><head><title>Fixture Controls</title></head><body>"
            '<div id="load-status">loading</div>'
            '<nav><p><a href="next.html">Docs</a></p>'
            '<p><a href="index.html">Home</a></p></nav>'
            "<h1>Fixture Controls</h1>"
            '<div><label for="email">Email</label>'
            '<input id="email" type="text" value="seeded@example.test"></div>'
            '<div><label for="pwd">Password</label>'
            '<input id="pwd" type="password" value="seeded-secret"></div>'
            '<input type="hidden" name="token" value="secret-token"'
            ' aria-label="Internal token">'
            '<button type="button">Save</button>'
            "<ul><li>first item</li><li>second item</li></ul>"
            '<article aria-label="Profile"><p>Profile body text</p></article>'
            "<table><tr><td>R1C1</td></tr></table>"
            '<iframe src="rich-child.html"></iframe>'
            '<iframe src="/frameset-frame.html"></iframe>'
            "<script>"
            "window.addEventListener('load', function () {"
            "  document.getElementById('load-status').textContent = 'frames ready';"
            "  const observer = new MutationObserver(function () {"
            "    const request = new XMLHttpRequest();"
            "    request.open('GET', '/mutation-event?event=dom-mutation', false);"
            "    request.send();"
            "  });"
            "  observer.observe(document, {subtree:true, childList:true, "
            "attributes:true, characterData:true});"
            "  window.addEventListener('pagehide', () => observer.disconnect(), "
            "{once:true});"
            "  const ready = new XMLHttpRequest();"
            "  ready.open('GET', '/mutation-event?event=observer-ready', false);"
            "  ready.send();"
            "});"
            "</script>"
            "</body></html>",
            encoding="utf-8",
        )
        (pages / "rich-child.html").write_text(
            "<html><body>"
            '<button id="child-action" type="button">Child action</button>'
            '<p><a href="next.html">Child link</a></p>'
            "<script>document.getElementById('child-action').addEventListener("
            "'click',event=>{event.target.textContent='child clicked';});</script>"
            "</body></html>",
            encoding="utf-8",
        )
        (pages / "popup.html").write_text(
            "<html><head><title>Popup Opener</title></head><body>"
            '<p>popup ready</p><button id="open" type="button">Open popup</button>'
            "<script>document.getElementById('open').addEventListener('click',()=>{"
            "window.open('popup-target.html','_blank');});</script></body></html>",
            encoding="utf-8",
        )
        (pages / "popup-target.html").write_text(
            "<html><head><title>Popup Target</title></head>"
            "<body><p>popup target</p></body></html>",
            encoding="utf-8",
        )
        bounded_parts = ["<html><head><title>Output Bounds</title></head><body>"]
        for index in range(140):
            bounded_parts.append(
                f"<p>bounded text {index:03d} {'x' * 160}</p>"
                f'<button type="button">Bounded button {index:03d} '
                f"{'n' * 80}</button>"
            )
        bounded_parts.append("<p>bounds tail</p></body></html>")
        (pages / "bounds.html").write_text("".join(bounded_parts), encoding="utf-8")
        (pages / "hard-bounds.html").write_text(
            "<html><head><title>Hard Output Bounds</title></head><body>"
            '<p>hard bounds ready</p><div id="payload"></div>'
            "<script>document.getElementById('payload').textContent="
            "'x'.repeat(16*1024*1024+1);</script></body></html>",
            encoding="utf-8",
        )
        (pages / "hard-link-bounds.html").write_text(
            "<html><head><title>Hard Link Bounds</title></head><body>"
            '<a id="oversized" href="https://example.test/">Oversized link</a>'
            "<script>document.getElementById('oversized').setAttribute('href',"
            "'https://example.test/'+ 'x'.repeat(16*1024*1024+1));</script>"
            "</body></html>",
            encoding="utf-8",
        )
        (pages / "input-sequence.html").write_text(
            "<html><head><title>Input Sequence</title></head><body>"
            '<p>sequence ready</p><button id="record" type="button">'
            'Record input</button><p id="status">clicks 0</p><script>'
            "const id=new URLSearchParams(location.search).get('id');let count=0;"
            "function record(value){const request=new XMLHttpRequest();"
            "request.open('GET','/input-event?value='+encodeURIComponent(value),false);"
            "request.send();}"
            "document.getElementById('record').addEventListener('click',()=>{"
            "record(id+':start');const deadline=performance.now()+1000;"
            "while(performance.now()<deadline){}count+=1;"
            "document.getElementById('status').textContent='clicks '+count;"
            "record(id+':end');});</script></body></html>",
            encoding="utf-8",
        )
        (pages / "markers.html").write_text(
            "<html><body><h1>Marker Check</h1><ul><li>stable</li></ul></body></html>",
            encoding="utf-8",
        )
        (pages / "delayed.html").write_text(
            "<html><head><title>Fixture Delayed</title></head><body>"
            '<p id="flip">before</p>'
            "<script>setTimeout(function () {"
            "  document.getElementById('flip').textContent = 'after';"
            "}, 300);</script></body></html>",
            encoding="utf-8",
        )
        (pages / "swapped-input.html").write_text(
            "<html><head><title>Fixture Swapped Input</title><style>"
            "body{margin:0}.at{position:absolute;left:40px;width:240px}"
            "input{width:220px;height:24px}iframe{height:60px;border:0}"
            "</style></head><body>"
            '<p id="ready">swap ready</p>'
            '<div class="at" style="top:60px" role="combobox" aria-label="Replaced">'
            '<input id="replaced" aria-label="Replaced field"></div>'
            '<div id="handed-box" class="at" style="top:120px" role="combobox" '
            'aria-label="Handed" aria-controls="handed-popup" aria-expanded="false">'
            '<input id="handed" aria-label="Handed field"></div>'
            '<div class="at" style="top:180px">'
            '<input id="leaving" aria-label="Leaving field"></div>'
            '<div class="at" style="top:240px">'
            '<input id="framing" aria-label="Framing field"></div>'
            '<div id="handed-popup" class="at" style="top:300px" role="dialog" hidden>'
            '<input id="handed-search" aria-label="Handed search"></div>'
            '<div class="at" style="top:360px">'
            '<input id="unrelated" aria-label="Unrelated field"></div>'
            '<iframe id="frame" class="at" style="top:420px" '
            'srcdoc="<input id=inner aria-label=Inner>"></iframe>'
            "<script>(()=>{"
            "const at=id=>document.getElementById(id);"
            "at('replaced').addEventListener('focus',()=>{"
            "const twin=document.createElement('input');"
            "twin.setAttribute('aria-label','Replacement field');"
            "at('replaced').replaceWith(twin);twin.focus();},{once:true});"
            "at('handed').addEventListener('focus',()=>{"
            "at('handed-box').setAttribute('aria-expanded','true');"
            "at('handed-popup').hidden=false;at('handed-search').focus();});"
            "at('leaving').addEventListener('focus',()=>at('unrelated').focus());"
            "at('framing').addEventListener('focus',()=>"
            "at('frame').contentDocument.getElementById('inner').focus());"
            "})();</script></body></html>",
            encoding="utf-8",
        )
        (pages / "swapped-refusals.html").write_text(
            "<html><head><title>Fixture Swapped Refusals</title><style>"
            "body{margin:0}.at{position:absolute;left:40px;width:240px}"
            ".far{position:absolute;left:600px;width:240px}"
            "input{width:220px;height:24px}"
            "</style></head><body>"
            '<p id="ready">refusals ready</p>'
            '<input id="to-password" class="at" style="top:60px" '
            'aria-label="Text to password">'
            '<input id="to-text" class="at" style="top:110px" type="password" '
            'aria-label="Password to text">'
            '<input id="to-time" class="at" style="top:160px" type="date" '
            'aria-label="Date to time">'
            '<div class="at" style="top:210px;width:520px" role="combobox" '
            'aria-label="Wrapped" aria-expanded="true" aria-controls="wrapped-popup">'
            '<input id="wrapped" aria-label="Wrapped field">'
            '<input id="wrapper-other" style="margin-left:40px" '
            'aria-label="Wrapper other"></div>'
            '<div id="wrapped-popup" class="far" style="top:210px" role="listbox">'
            '<div role="option">Wrapped option</div></div>'
            '<div class="at" style="top:310px" role="combobox" aria-label="Several" '
            'aria-expanded="true" aria-controls="several-a several-b">'
            '<input id="several" aria-label="Several field"></div>'
            '<div id="several-a" class="far" style="top:310px" role="dialog">'
            '<input id="several-search" aria-label="Several search"></div>'
            '<div id="several-b" class="far" style="top:360px" role="listbox">'
            '<div role="option">Several option</div></div>'
            '<div class="at" style="top:410px" role="combobox" aria-label="Shadow" '
            'aria-expanded="true" aria-controls="shadow-popup">'
            '<input id="shadow" aria-label="Shadow field"></div>'
            '<div id="shadow-host" class="far" style="top:410px"></div>'
            '<input id="kept" class="at" style="top:460px" aria-label="Kept field">'
            '<input id="overlay" class="at" style="top:460px" '
            'aria-label="Overlay field">'
            '<input id="wandering" class="at" style="top:510px" '
            'aria-label="Wandering field">'
            '<input id="wandered" class="far" style="top:510px" '
            'aria-label="Wandered field">'
            '<input id="pressed" class="at" style="top:560px" '
            'aria-label="Press field">'
            '<input id="log" class="far" style="top:60px" readonly '
            'aria-label="Key log">'
            "<script>(()=>{"
            "const at=id=>document.getElementById(id);"
            "const swap=(id,label,type)=>at(id).addEventListener('focus',()=>{"
            "const twin=document.createElement('input');"
            "twin.className='at';twin.style.top=at(id).style.top;"
            "if(type)twin.type=type;twin.setAttribute('aria-label',label);"
            "at(id).replaceWith(twin);twin.focus();},{once:true});"
            "swap('to-password','Password twin','password');"
            "swap('to-text','Text twin','text');"
            "swap('to-time','Time twin','time');"
            "swap('pressed','Press twin','text');"
            "at('wrapped').addEventListener('focus',()=>at('wrapper-other').focus());"
            "at('several').addEventListener('focus',()=>at('several-search').focus());"
            "const shadow=at('shadow-host').attachShadow({mode:'open'});"
            'shadow.innerHTML=\'<div id="shadow-popup" role="dialog">'
            '<input aria-label="Shadow search"></div>\';'
            "at('shadow').addEventListener('focus',()=>"
            "shadow.querySelector('input').focus());"
            "at('overlay').addEventListener('mousedown',event=>{"
            "event.preventDefault();at('overlay').remove();});"
            "at('wandering').addEventListener('click',()=>"
            "setTimeout(()=>at('wandered').focus(),90));"
            "document.addEventListener('keydown',event=>{"
            "at('log').value+=event.key;},true);"
            "at('kept').focus();"
            "})();</script></body></html>",
            encoding="utf-8",
        )
        (pages / "actions.html").write_text(
            "<html><head><title>Fixture Actions</title>"
            "<style>"
            "body{width:1800px;height:1800px;margin:0;padding:20px}"
            "#pane{width:240px;height:180px;overflow:scroll}"
            "#pane-content{width:800px;height:700px}"
            "#shadow-host{position:fixed;left:calc(50% - 120px);"
            "top:calc(50% - 90px);width:240px;height:180px;z-index:2}"
            "#page-status{position:fixed;right:10px;top:10px}"
            "</style></head><body>"
            '<p id="ready">actions ready</p>'
            '<button id="click" type="button">Click target</button>'
            '<button id="hover" type="button">Hover target</button>'
            '<label><input id="toggle" type="checkbox"> Toggle</label>'
            '<label for="fill">Fill input</label>'
            '<input id="fill" value="seed">'
            '<label for="type">Type input</label>'
            '<input id="type" value="start">'
            '<label for="press">Press input</label>'
            '<input id="press">'
            '<label for="choice">Choice</label>'
            '<select id="choice"><option value="one">One</option>'
            '<option value="two">Two</option></select>'
            '<div id="pane" role="region" aria-label="Scroll pane" tabindex="0">'
            '<div id="pane-content">pane content</div></div>'
            '<div id="shadow-host" role="region"'
            ' aria-label="Shadow scroll pane" tabindex="0"></div>'
            '<p id="action-status">idle</p><p id="pane-status">pane-idle</p>'
            '<p id="page-status">page-idle</p>'
            "<script>"
            "const actionStatus=document.getElementById('action-status');"
            "document.getElementById('click').addEventListener('click',()=>{"
            "actionStatus.textContent='clicked';});"
            "document.getElementById('hover').addEventListener('mouseover',()=>{"
            "actionStatus.textContent='hovered';});"
            "document.getElementById('toggle').addEventListener('change',event=>{"
            "actionStatus.textContent=event.target.checked?'checked':'unchecked';});"
            "document.getElementById('press').addEventListener('keydown',event=>{"
            "if(event.key==='Enter')actionStatus.textContent='pressed';});"
            "document.getElementById('choice').addEventListener('change',event=>{"
            "actionStatus.textContent='selected-'+event.target.value;});"
            "function reportMovement(position,status,prefix,x,y){"
            "const deadline=performance.now()+1000;function check(){"
            "const current=position(),dx=current.x-x,dy=current.y-y;"
            "if(dx!==0||dy!==0){status.textContent=prefix+'-'"
            "+(Math.abs(dx)>Math.abs(dy)?(dx>0?'right':'left')"
            ":(dy>0?'down':'up'));return;}"
            "if(performance.now()<deadline){setTimeout(check,50);return;}"
            "status.textContent=prefix+'-no-move';}setTimeout(check,50);}"
            "function resting(position){let rest=position(),wheeled=-Infinity;"
            "setInterval(()=>{if(performance.now()-wheeled>300)rest=position();},50);"
            "return()=>{wheeled=performance.now();return rest;};}"
            "const pane=document.getElementById('pane');"
            "const paneStatus=document.getElementById('pane-status');"
            "pane.scrollLeft=200;pane.scrollTop=200;"
            "const paneRest=resting(()=>({x:pane.scrollLeft,y:pane.scrollTop}));"
            "pane.addEventListener('wheel',event=>{"
            "const {x,y}=paneRest();"
            "reportMovement(()=>({x:pane.scrollLeft,y:pane.scrollTop}),"
            "paneStatus,'pane',x,y);});"
            "const shadowHost=document.getElementById('shadow-host');"
            "const shadowRoot=shadowHost.attachShadow({mode:'open'});"
            "shadowRoot.innerHTML='<style>html,body{margin:0}'"
            "+'#shadow-pane{width:240px;height:180px;overflow:scroll}'"
            "+'#shadow-content{width:800px;height:700px}</style>'"
            '+\'<div id="shadow-pane"><div id="shadow-content">\''
            "+'shadow pane content</div></div>';"
            "const shadowPane=shadowRoot.getElementById('shadow-pane');"
            "shadowPane.scrollLeft=200;shadowPane.scrollTop=200;"
            "const pageStatus=document.getElementById('page-status');"
            "const pageRest=resting(()=>({x:window.scrollX,y:window.scrollY}));"
            "window.addEventListener('wheel',event=>{"
            "if(pane.contains(event.target))return;"
            "const {x,y}=pageRest();"
            "reportMovement(()=>({x:window.scrollX,y:window.scrollY}),"
            "pageStatus,'page',x,y);});"
            "</script></body></html>",
            encoding="utf-8",
        )

        def shadow_cover_page(mode: str) -> str:
            return (
                "<html><head><style>"
                "html,body{margin:0;min-height:1800px}"
                "#shadow-cover{position:fixed;inset:0;display:block}"
                "</style></head><body>"
                '<div id="shadow-cover"></div>'
                '<p id="ready">shadow route exhaustion ready</p>'
                "<script>"
                "const host=document.getElementById('shadow-cover');"
                f"const root=host.attachShadow({{mode:'{mode}'}});"
                "root.innerHTML='<style>html,body{margin:0}'"
                "+'#pane{width:100vw;height:100vh;overflow:scroll}'"
                "+'#content{width:2000px;height:2000px}</style>'"
                '+\'<div id="pane"><div id="content">covered</div></div>\';'
                "const pane=root.getElementById('pane');"
                "pane.scrollLeft=200;pane.scrollTop=200;"
                "</script></body></html>"
            )

        (pages / "shadow-route-exhausted.html").write_text(
            shadow_cover_page("open"), encoding="utf-8"
        )
        (pages / "closed-shadow-route.html").write_text(
            shadow_cover_page("closed"), encoding="utf-8"
        )
        (pages / "detach.html").write_text(
            '<html><body><p id="status">waiting</p>'
            '<button id="remove">Remove me</button>'
            '<button id="hide">Hide me</button>'
            f"<script>{RELEASED_SCRIPT}released('detach', function () {{"
            "  document.getElementById('remove').remove();"
            "  document.getElementById('hide').style.display = 'none';"
            "  document.getElementById('status').textContent = 'changed';"
            "});</script></body></html>",
            encoding="utf-8",
        )
        (pages / "action-changes.html").write_text(
            "<html><head><title>Action Changes</title></head><body>"
            '<p id="status">changes ready</p>'
            '<a href="next.html">Go next</a>'
            '<button id="delete">Delete</button>'
            '<button id="reveal">Reveal</button>'
            '<div id="revealed"></div>'
            '<button id="rerender">Rerender</button>'
            '<div id="slot"><button id="apply">Apply</button></div>'
            '<button id="split">Split</button>'
            '<div id="pair"><button id="share">Share</button></div>'
            "<script>"
            "var banner = document.getElementById('status');"
            "function say(text) { banner.textContent = text; }"
            "document.getElementById('delete').onclick = function () {"
            "  say(confirm('Delete everything?') ? 'deleted' : 'kept');"
            "};"
            "document.getElementById('reveal').onclick = function () {"
            "  setTimeout(function () {"
            "    var area = document.getElementById('revealed');"
            "    ['Confirm', 'Dismiss'].forEach(function (label) {"
            "      var control = document.createElement('button');"
            "      control.textContent = label;"
            "      control.onclick = function () { say(label.toLowerCase()); };"
            "      area.appendChild(control);"
            "    });"
            "  }, 150);"
            "};"
            "function bindApply(control) {"
            "  control.onclick = function () { say('applied'); };"
            "}"
            "bindApply(document.getElementById('apply'));"
            "document.getElementById('rerender').onclick = function () {"
            "  var slot = document.getElementById('slot');"
            "  slot.innerHTML = '';"
            "  var fresh = document.createElement('button');"
            "  fresh.textContent = 'Apply';"
            "  bindApply(fresh);"
            "  slot.appendChild(fresh);"
            "};"
            "document.getElementById('split').onclick = function () {"
            "  var pair = document.getElementById('pair');"
            "  pair.innerHTML = '';"
            "  ['one', 'two'].forEach(function (id) {"
            "    var copy = document.createElement('button');"
            "    copy.textContent = 'Share';"
            "    copy.onclick = function () { say('shared ' + id); };"
            "    pair.appendChild(copy);"
            "  });"
            "};"
            "</script></body></html>",
            encoding="utf-8",
        )
        (pages / "frame-order.html").write_text(
            '<html><body><a href="#before">Before</a>'
            '<iframe src="rich-child.html"></iframe>'
            '<a href="#after">After</a></body></html>',
            encoding="utf-8",
        )
        (pages / "replacement.html").write_text(
            '<html><body><a id="replaceable" href="before-target.html">'
            'Replaceable</a><p id="status">before replacement</p><script>'
            f"{RELEASED_SCRIPT}released('replacement', function () {{"
            "  const old = document.getElementById('replaceable');"
            "  const replacement = document.createElement('a');"
            "  replacement.id = 'replaceable';"
            "  replacement.href = 'after-target.html';"
            "  replacement.textContent = 'Replaceable';"
            "  old.replaceWith(replacement);"
            "  document.getElementById('status').textContent = 'after replacement';"
            "});</script></body></html>",
            encoding="utf-8",
        )
        (pages / "before-target.html").write_text(
            "<html><body><p>before target</p></body></html>",
            encoding="utf-8",
        )
        (pages / "after-target.html").write_text(
            "<html><body><p>after target</p></body></html>",
            encoding="utf-8",
        )
        (pages / "recovery.html").write_text(
            "<html><head><title>Fixture Recovery</title></head><body>"
            '<p id="ready">recovery ready</p>'
            '<label for="native">Native choice</label>'
            '<select id="native"><option value="one">One</option>'
            '<option value="two">Two</option></select>'
            '<button id="custom" type="button" role="combobox"'
            ' aria-label="Custom choice" aria-expanded="false">Custom choice</button>'
            '<button id="plain" type="button">Plain button</button>'
            '<p id="status">idle</p>'
            "<script>"
            "document.getElementById('native').addEventListener('change',event=>{"
            "document.getElementById('status').textContent="
            "'selected-'+event.target.value;});"
            "document.getElementById('custom').addEventListener('click',()=>{"
            "document.getElementById('status').textContent='custom-clicked';});"
            "</script></body></html>",
            encoding="utf-8",
        )
        (pages / "frameset-frame.html").write_text(
            '<html><frameset rows="*"><frame src="about:blank"></frameset></html>',
            encoding="utf-8",
        )
        titles = pages / "titles"
        titles.mkdir()
        for name, head in TITLE_PAGES.items():
            (titles / f"{name}.html").write_text(
                f"<html><head>{head}</head><body><p>{name}</p></body></html>",
                encoding="utf-8",
            )
        (titles / "deferred-title.js").write_text(
            f"document.title = {json.dumps(DEFERRED_TITLE)};", encoding="utf-8"
        )
        fixture = self

        class FixtureHandler(QuietHandler):
            def do_GET(self) -> None:
                parsed = urlparse(self.path)
                if parsed.path == "/input-event":
                    values = parse_qs(parsed.query).get("value", [])
                    if len(values) != 1:
                        self.send_error(400)
                        return
                    fixture._record_input_event(values[0])
                elif parsed.path == "/mutation-event":
                    events = parse_qs(parsed.query).get("event", [])
                    if len(events) != 1 or events[0] not in {
                        "dom-mutation",
                        "observer-ready",
                    }:
                        self.send_error(400)
                        return
                    fixture._record_mutation_event(events[0])
                elif parsed.path == "/release":
                    names = parse_qs(parsed.query).get("name", [])
                    if len(names) != 1:
                        self.send_error(400)
                        return
                    if not fixture._until_released(names[0]):
                        self.send_error(503)
                        return
                    self.send_response(200)
                    self.send_header("Content-Type", "image/gif")
                    self.send_header("Cache-Control", "no-store")
                    self.send_header("Content-Length", str(len(RELEASE_IMAGE)))
                    self.end_headers()
                    _ = self.wfile.write(RELEASE_IMAGE)
                    return
                elif parsed.path == "/challenge":
                    response = (
                        b"<html><head><title>Just a moment...</title></head>"
                        b"<body><p>Verifying you are human.</p></body></html>"
                    )
                    self.send_response(403)
                    self.send_header("Content-Type", "text/html; charset=utf-8")
                    self.send_header("Content-Length", str(len(response)))
                    self.end_headers()
                    _ = self.wfile.write(response)
                    return
                elif parsed.path.startswith(("/challenge/", TURNSTILE_FRAME_PATH)):
                    fixture._serve_challenge(self, parsed)
                    return
                elif parsed.path == "/redirect":
                    self.send_response(302)
                    self.send_header("Location", "/next.html")
                    self.send_header("Content-Length", "0")
                    self.end_headers()
                    return
                else:
                    super().do_GET()
                    return
                response = b"ok"
                self.send_response(200)
                self.send_header("Content-Type", "text/plain")
                self.send_header("Content-Length", str(len(response)))
                self.end_headers()
                _ = self.wfile.write(response)

        handler = partial(FixtureHandler, directory=str(pages))
        self._server = ThreadingHTTPServer(("127.0.0.1", 0), handler)
        self._thread = threading.Thread(target=self._server.serve_forever, daemon=True)
        self._thread.start()

    @property
    def index_url(self) -> str:
        host, port = self._server.server_address[:2]
        return f"http://{host}:{port}/index.html"

    @property
    def challenge_url(self) -> str:
        host, port = self._server.server_address[:2]
        return f"http://{host}:{port}/challenge"

    @property
    def redirect_url(self) -> str:
        host, port = self._server.server_address[:2]
        return f"http://{host}:{port}/redirect"

    @property
    def linker_url(self) -> str:
        host, port = self._server.server_address[:2]
        return f"http://{host}:{port}/linker.html"

    @property
    def next_url(self) -> str:
        host, port = self._server.server_address[:2]
        return f"http://{host}:{port}/next.html"

    @property
    def url_links_url(self) -> str:
        host, port = self._server.server_address[:2]
        return f"http://{host}:{port}/url-links.html"

    @property
    def frame_target_url(self) -> str:
        host, port = self._server.server_address[:2]
        return f"http://{host}:{port}/frame-local/frame-target.html"

    @property
    def replacement_url(self) -> str:
        host, port = self._server.server_address[:2]
        return f"http://{host}:{port}/replacement.html"

    @property
    def before_target_url(self) -> str:
        host, port = self._server.server_address[:2]
        return f"http://{host}:{port}/before-target.html"

    @property
    def after_target_url(self) -> str:
        host, port = self._server.server_address[:2]
        return f"http://{host}:{port}/after-target.html"

    @property
    def profile_state_url(self) -> str:
        host, port = self._server.server_address[:2]
        return f"http://{host}:{port}/profile-state.html"

    @property
    def rich_url(self) -> str:
        host, port = self._server.server_address[:2]
        return f"http://{host}:{port}/rich.html"

    @property
    def popup_url(self) -> str:
        host, port = self._server.server_address[:2]
        return f"http://{host}:{port}/popup.html"

    @property
    def popup_target_url(self) -> str:
        host, port = self._server.server_address[:2]
        return f"http://{host}:{port}/popup-target.html"

    @property
    def bounds_url(self) -> str:
        host, port = self._server.server_address[:2]
        return f"http://{host}:{port}/bounds.html"

    @property
    def hard_bounds_url(self) -> str:
        host, port = self._server.server_address[:2]
        return f"http://{host}:{port}/hard-bounds.html"

    @property
    def hard_link_bounds_url(self) -> str:
        host, port = self._server.server_address[:2]
        return f"http://{host}:{port}/hard-link-bounds.html"

    def input_sequence_url(self, sequence_id: str) -> str:
        host, port = self._server.server_address[:2]
        return f"http://{host}:{port}/input-sequence.html?id={quote(sequence_id)}"

    def title_url(self, name: str) -> str:
        host, port = self._server.server_address[:2]
        return f"http://{host}:{port}/titles/{name}.html"

    def _challenge_url(self, path: str, host: str = "127.0.0.1") -> str:
        port = self._server.server_address[1]
        return f"http://{host}:{port}/challenge/{path}"

    @property
    def challenge_auto_clears_url(self) -> str:
        return self._challenge_url("auto-clears")

    @property
    def challenge_cookie_clears_url(self) -> str:
        return self._challenge_url("cookie-clears")

    @property
    def challenge_ip_restricted_url(self) -> str:
        return self._challenge_url("ip-restricted")

    @property
    def challenge_block_mention_url(self) -> str:
        return self._challenge_url("block-mention")

    @property
    def challenge_turnstile_clears_url(self) -> str:
        return self._challenge_url("turnstile-clears")

    @property
    def challenge_turnstile_stuck_url(self) -> str:
        return self._challenge_url("turnstile-stuck")

    @property
    def challenge_checkbox_clears_url(self) -> str:
        return self._challenge_url("checkbox-clears")

    @property
    def challenge_checkbox_loop_url(self) -> str:
        return self._challenge_url("checkbox-loop")

    @property
    def challenge_puzzle_url(self) -> str:
        return self._challenge_url("puzzle")

    @property
    def challenge_cleared_url(self) -> str:
        return self._challenge_url("cleared")

    def challenge_requests(self) -> list[str]:
        with self._challenge_lock:
            return list(self._challenge_requests)

    def _challenge_frame(
        self, widget: str, next_url: str, frame_host: str = "localhost"
    ) -> str:
        host, port = self._server.server_address[:2]
        target = quote(f"http://{host}:{port}{next_url}", safe="")
        return (
            f'<iframe width="320" height="80" '
            f'src="http://{frame_host}:{port}/challenge/frame?widget={widget}'
            f'&next={target}"></iframe>'
        )

    def _turnstile_frame(self, next_url: str | None) -> str:
        host, port = self._server.server_address[:2]
        query = (
            ""
            if next_url is None
            else "?next=" + quote(f"http://{host}:{port}{next_url}", safe="")
        )
        return (
            '<iframe width="300" height="65" style="border:none" '
            f'src="http://challenges.cloudflare.com.localhost:{port}'
            f'{TURNSTILE_FRAME_PATH}{query}"></iframe>'
        )

    def _challenge_page(
        self, name: str, query: dict[str, list[str]], cookies: str
    ) -> tuple[int, str] | None:
        if name == "ip-restricted":
            return 403, (
                "<html><head><title>Example shop</title></head>"
                "<body><p>Example shop</p></body></html>"
            )
        if name == "block-mention":
            nav = "".join(
                f"<a href='/{label.lower()}'>{label}</a> "
                for label in (
                    "Community",
                    "Categories",
                    "Latest",
                    "Top",
                    "About",
                    "Help",
                    "Terms",
                    "Privacy",
                    "Cookies",
                    "Contact",
                    "Related",
                    "alex_k",
                )
            )
            return 200, (
                "<html><head><title>Sorry, you have been blocked - Community"
                "</title></head><body>"
                f"<header>{nav}<input type='search' aria-label='Search'></header>"
                "<main><h1>Sorry, you have been blocked</h1>"
                "<p>That is all I see when I open my bank's site. Is it my VPN?</p>"
                "<button>Reply</button></main></body></html>"
            )
        if name in {"turnstile-clears", "turnstile-stuck"}:
            return 403, (
                "<html><head><title>Just a moment...</title></head><body>"
                "<p>Verify you are human by completing the action below.</p>"
                + self._turnstile_frame(
                    "/challenge/cleared?from=turnstile"
                    if name == "turnstile-clears"
                    else None
                )
                + "</body></html>"
            )
        if name == TURNSTILE_FRAME_PATH:
            return 200, TURNSTILE_FRAME_DOCUMENT
        if name == "turnstile-clicked":
            return 200, "ok"
        if name == "cookie-clears":
            if "cf_clearance=" in cookies:
                return 200, (
                    "<html><head><title>Welcome</title></head>"
                    "<body><h1>Welcome</h1></body></html>"
                )
            return 403, (
                "<html><head><title>Just a moment...</title></head><body>"
                "<p>Verifying you are human.</p><script>"
                "const landing=location.pathname;"
                "history.replaceState(null,'',landing+'?__cf_chl_rt_tk=fixture');"
                "setTimeout(function(){"
                "document.cookie='cf_clearance=fixture; path=/challenge';"
                "location.replace(landing);},1000);"
                "</script></body></html>"
            )
        if name == "auto-clears":
            return 403, (
                "<html><head><title>Just a moment...</title></head><body>"
                "<p>Verifying you are human.</p><script>"
                "setTimeout(function(){document.title='Welcome';"
                "document.body.innerHTML='<h1>Welcome</h1>';},1000);"
                "</script></body></html>"
            )
        if name in {"checkbox-clears", "checkbox-loop"}:
            round_number = int(query.get("round", ["1"])[0])
            next_url = (
                "/challenge/cleared?from=checkbox"
                if name == "checkbox-clears"
                else f"/challenge/checkbox-loop?round={round_number + 1}"
            )
            return 403, (
                "<html><head><title>Just a moment...</title></head><body>"
                "<p>Verify you are human by completing the action below.</p>"
                + self._challenge_frame(
                    "cf-turnstile", next_url, "challenges.cloudflare.com.localhost"
                )
                + "</body></html>"
            )
        if name == "puzzle":
            return 403, (
                "<html><head><title>Human check</title></head><body>"
                "<p>hCaptcha challenge</p>"
                "<p>Please complete the security check</p>"
                + self._challenge_frame("decoy", "/challenge/cleared?from=puzzle")
                + "</body></html>"
            )
        if name == "frame":
            return 200, (
                "<html><body><label>"
                '<input id="box" type="checkbox" style="width:28px;height:28px">'
                " I am human</label><script>"
                "const next=new URLSearchParams(location.search).get('next');"
                "document.getElementById('box').addEventListener('change',"
                "()=>{window.top.location.href=next;});"
                "</script></body></html>"
            )
        if name == "cleared":
            return 200, (
                "<html><head><title>Welcome</title></head>"
                "<body><h1>Welcome</h1></body></html>"
            )
        return None

    def _serve_challenge(
        self, handler: BaseHTTPRequestHandler, parsed: ParseResult
    ) -> None:
        with self._challenge_lock:
            self._challenge_requests.append(
                parsed.path + (f"?{parsed.query}" if parsed.query else "")
            )
        page = self._challenge_page(
            parsed.path.removeprefix("/challenge/"),
            parse_qs(parsed.query),
            handler.headers.get("Cookie", ""),
        )
        if page is None:
            handler.send_error(404)
            return
        status, document = page
        body = document.encode()
        handler.send_response(status)
        if status == 403:
            vendor_cookie = (
                "datadome" if parsed.path.endswith("/ip-restricted") else "__cf_bm"
            )
            handler.send_header(
                "Set-Cookie", f"{vendor_cookie}=fixture; Path=/challenge"
            )
        handler.send_header("Content-Type", "text/html; charset=utf-8")
        handler.send_header("Content-Length", str(len(body)))
        handler.end_headers()
        _ = handler.wfile.write(body)

    def _record_input_event(self, event: str) -> None:
        with self._input_event_condition:
            self._input_event_log.append(event)
            self._input_event_condition.notify_all()

    def clear_input_events(self) -> None:
        with self._input_event_condition:
            self._input_event_log.clear()

    def wait_for_input_event(self, event: str, timeout: float) -> bool:
        deadline = time.monotonic() + timeout
        with self._input_event_condition:
            while event not in self._input_event_log:
                remaining = deadline - time.monotonic()
                if remaining <= 0:
                    return False
                self._input_event_condition.wait(remaining)
            return True

    def input_events(self) -> list[str]:
        with self._input_event_condition:
            return list(self._input_event_log)

    def _record_mutation_event(self, event: str) -> None:
        with self._mutation_event_condition:
            self._mutation_event_log.append(event)
            self._mutation_event_condition.notify_all()

    def clear_mutation_events(self) -> None:
        with self._mutation_event_condition:
            self._mutation_event_log.clear()

    def wait_for_mutation_event(self, event: str, timeout: float) -> bool:
        deadline = time.monotonic() + timeout
        with self._mutation_event_condition:
            while event not in self._mutation_event_log:
                remaining = deadline - time.monotonic()
                if remaining <= 0:
                    return False
                self._mutation_event_condition.wait(remaining)
            return True

    def mutation_events(self) -> list[str]:
        with self._mutation_event_condition:
            return list(self._mutation_event_log)

    def release(self, name: str) -> None:
        with self._release_condition:
            self._released.add(name)
            self._release_condition.notify_all()

    def _until_released(self, name: str) -> bool:
        with self._release_condition:
            _ = self._release_condition.wait_for(
                lambda: name in self._released or self._closed
            )
            return name in self._released

    @property
    def markers_url(self) -> str:
        host, port = self._server.server_address[:2]
        return f"http://{host}:{port}/markers.html"

    @property
    def delayed_url(self) -> str:
        host, port = self._server.server_address[:2]
        return f"http://{host}:{port}/delayed.html"

    @property
    def swapped_input_url(self) -> str:
        host, port = self._server.server_address[:2]
        return f"http://{host}:{port}/swapped-input.html"

    @property
    def swapped_refusals_url(self) -> str:
        host, port = self._server.server_address[:2]
        return f"http://{host}:{port}/swapped-refusals.html"

    @property
    def actions_url(self) -> str:
        host, port = self._server.server_address[:2]
        return f"http://{host}:{port}/actions.html"

    @property
    def shadow_route_exhausted_url(self) -> str:
        host, port = self._server.server_address[:2]
        return f"http://{host}:{port}/shadow-route-exhausted.html"

    @property
    def closed_shadow_route_url(self) -> str:
        host, port = self._server.server_address[:2]
        return f"http://{host}:{port}/closed-shadow-route.html"

    @property
    def recovery_url(self) -> str:
        host, port = self._server.server_address[:2]
        return f"http://{host}:{port}/recovery.html"

    @property
    def detach_url(self) -> str:
        host, port = self._server.server_address[:2]
        return f"http://{host}:{port}/detach.html"

    @property
    def action_changes_url(self) -> str:
        host, port = self._server.server_address[:2]
        return f"http://{host}:{port}/action-changes.html"

    @property
    def frame_order_url(self) -> str:
        host, port = self._server.server_address[:2]
        return f"http://{host}:{port}/frame-order.html"

    def close(self) -> None:
        with self._release_condition:
            if self._closed:
                return
            self._closed = True
            self._release_condition.notify_all()
        self._server.shutdown()
        self._server.server_close()
        self._thread.join(5)


def broker_bin(environ: Mapping[str, str] = os.environ) -> Path:
    value = environ.get(BROKER_BIN_ENV)
    if not value:
        raise RuntimeError(
            f"{BROKER_BIN_ENV} is unset; build betake-broker with devenv shell -- "
            "cargo build --locked --bin betake-broker and set "
            f"{BROKER_BIN_ENV} to target/debug/betake-broker"
        )
    return Path(value).absolute() if "/" in value else Path(value)


def account_homes(environ: Mapping[str, str]) -> tuple[Path, ...]:
    homes = [environ.get("HOME") or ""]
    try:
        homes.append(pwd.getpwuid(os.getuid()).pw_dir)
    except KeyError:
        pass
    return tuple(Path(home).resolve() for home in homes if home)


def harness_temporary_dir(environ: Mapping[str, str]) -> Path:
    homes = account_homes(environ)
    for candidate in (environ.get("TMPDIR"), SYSTEM_TEMPORARY_DIR):
        if not candidate:
            continue
        temporary = Path(candidate).resolve()
        if not any(temporary.is_relative_to(home) for home in homes):
            return temporary
    raise RuntimeError(
        "no temporary directory outside HOME is available for the live harness"
    )


def harness_temporary_directory(
    environ: Mapping[str, str],
) -> tempfile.TemporaryDirectory[str]:
    homes = account_homes(environ)
    base = harness_temporary_dir(environ)
    for _ in range(16):
        temporary = tempfile.TemporaryDirectory(
            prefix=HARNESS_TEMPORARY_PREFIX, dir=base
        )
        root = Path(temporary.name).resolve()
        if not any(
            root.is_relative_to(home) or home.is_relative_to(root) for home in homes
        ):
            return temporary
        temporary.cleanup()
    raise RuntimeError(
        f"could not create a temporary directory outside HOME under {base}"
    )


def isolated_environment(environ: Mapping[str, str]) -> dict[str, str]:
    return {
        name: value for name, value in environ.items() if not name.startswith("BETAKE_")
    }


def client_environment(socket_path: Path, session: str | None) -> dict[str, str]:
    return {
        **isolated_environment(os.environ),
        "BETAKE_SOCKET_PATH": str(socket_path),
        **({} if session is None else {"BETAKE_SESSION": session}),
    }


def write_private_file(path: Path, payload: bytes) -> Path:
    path.parent.mkdir(mode=0o700, parents=True, exist_ok=True)
    path.parent.chmod(0o700)
    staged = path.with_name(f".{path.name}.tmp")
    descriptor = os.open(staged, os.O_WRONLY | os.O_CREAT | os.O_TRUNC, 0o600)
    with os.fdopen(descriptor, "wb") as file:
        file.write(payload)
    staged.replace(path)
    return path


def write_private_json(path: Path, record: object) -> Path:
    return write_private_file(path, json.dumps(record).encode())


def browser_events(journal_path: Path, after: int = 0) -> list[tuple[int, str, int]]:
    if not journal_path.is_file():
        return []
    with closing(
        sqlite3.connect(f"{journal_path.as_uri()}?mode=ro", uri=True)
    ) as journal:
        rows = journal.execute(
            "SELECT sequence, state_to, browser_generation FROM journal_events "
            "WHERE state_domain = 'browser' AND workspace_id IS NULL "
            "AND sequence > ? ORDER BY sequence",
            (after,),
        ).fetchall()
    return [(int(row[0]), str(row[1]), int(row[2])) for row in rows]


class BrokerExitError(AssertionError):
    pass


class BrokerProcess:
    def __init__(
        self,
        socket_path: Path,
        log_path: Path,
        journal_path: Path,
        environ: Mapping[str, str],
        *,
        kept: bool = False,
    ) -> None:
        self.socket_path = socket_path
        self.log_path = log_path
        self.journal_path = journal_path
        self.environ = dict(environ)
        self.kept = kept
        self.process: subprocess.Popen[bytes] | None = None

    @property
    def running(self) -> bool:
        return self.process is not None

    @property
    def alive(self) -> bool:
        return self.process is not None and self.process.poll() is None

    def log_tail(self) -> str:
        try:
            data = self.log_path.read_bytes()
        except OSError:
            return ""
        return data[-BROKER_LOG_TAIL_BYTES:].decode("utf-8", "replace")

    def start(self) -> None:
        if self.process is not None:
            return
        seen = browser_events(self.journal_path)
        after = seen[-1][0] if seen else 0
        with self.log_path.open("ab") as log:
            self.process = subprocess.Popen(
                [str(broker_bin())],
                env=self.environ,
                stdin=subprocess.DEVNULL,
                stdout=log,
                stderr=log,
            )
        try:
            self._await_listening(self.process)
            if self.environ.get(START_BROWSER_ENV) == "1":
                self._await_browser(after)
        except BaseException:
            self._terminate()
            raise

    def _await_listening(self, process: subprocess.Popen[bytes]) -> None:
        deadline = time.monotonic() + BROKER_READY_SECONDS
        while not self._listening():
            code = process.poll()
            if code is not None:
                raise BrokerExitError(
                    f"{broker_bin()} exited {code} before listening:\n{self.log_tail()}"
                )
            if time.monotonic() > deadline:
                raise BrokerExitError(f"{broker_bin()} did not listen in time")
            time.sleep(0.05)

    def _await_browser(self, after: int) -> None:
        deadline = time.monotonic() + BROWSER_TIMEOUT_SECONDS
        while True:
            states = [state for _, state, _ in browser_events(self.journal_path, after)]
            if "running" in states:
                return
            if "failed" in states or time.monotonic() > deadline:
                raise BrokerExitError(
                    f"the browser did not start: {states}\n{self.log_tail()}"
                )
            time.sleep(0.1)

    def _listening(self) -> bool:
        with socket.socket(socket.AF_UNIX, socket.SOCK_STREAM) as probe:
            try:
                probe.connect(str(self.socket_path))
            except OSError:
                return False
            return True

    def _terminate(self) -> int | None:
        process, self.process = self.process, None
        if process is None:
            return 0
        if process.poll() is None:
            process.send_signal(signal.SIGTERM)
        try:
            return process.wait(BROKER_STOP_SECONDS)
        except subprocess.TimeoutExpired:
            process.kill()
            process.wait()
            return None

    def stop(self) -> None:
        code = self._terminate()
        if code is None:
            raise BrokerExitError(
                f"{broker_bin()} did not stop in time:\n{self.log_tail()}"
            )
        if code != 0:
            raise BrokerExitError(f"{broker_bin()} exited {code}:\n{self.log_tail()}")

    def __enter__(self) -> Self:
        self.start()
        return self

    def __exit__(
        self,
        kind: type[BaseException] | None,
        error: BaseException | None,
        traceback: TracebackType | None,
    ) -> None:
        if self.kept:
            return
        if error is None:
            self.stop()
            return
        try:
            self.stop()
        except BrokerExitError:
            pass


def _clear_directory_contents(directory: Path) -> None:
    if not directory.is_dir():
        return
    for child in directory.iterdir():
        if child.is_dir() and not child.is_symlink():
            shutil.rmtree(child, ignore_errors=True)
        else:
            child.unlink(missing_ok=True)


class LiveHarness(LiveEngineCase):
    disable_addons = False
    ignore_https_errors = False
    private_idle_seconds: float = PRIVATE_BROWSER_IDLE_STOP_SECONDS
    firefox_prefs: Mapping[str, object] = {}
    search_engines: Mapping[str, Mapping[str, str]] | None = None
    shared_broker: ClassVar[bool] = False
    _shared_temporary: ClassVar[tempfile.TemporaryDirectory[str] | None] = None
    _shared_root: ClassVar[Path | None] = None
    _shared_process: ClassVar[BrokerProcess | None] = None
    _shared_test_counter: ClassVar[int] = 0

    @classmethod
    def setUpClass(cls) -> None:
        super().setUpClass()
        if cls.shared_broker:
            cls._shared_temporary = None
            cls._shared_root = None
            cls._shared_process = None
            cls._shared_test_counter = 0
            cls.addClassCleanup(cls._teardown_shared_broker)

    @classmethod
    def _ensure_shared_root(cls) -> Path:
        root = cls.__dict__.get("_shared_root")
        if root is None:
            temporary = harness_temporary_directory(os.environ)
            cls._shared_temporary = temporary
            root = Path(temporary.name).resolve()
            cls._shared_root = root
        return root

    @classmethod
    def _teardown_shared_broker(cls) -> None:
        root = cls.__dict__.get("_shared_root")
        temporary = cls.__dict__.get("_shared_temporary")
        process = cls.__dict__.get("_shared_process")
        cls._shared_process = None
        try:
            if process is not None:
                process.stop()
        finally:
            cls._shared_root = None
            cls._shared_temporary = None
            if root is not None:
                kept_output_dir = browser_output_dir()
                if kept_output_dir is not None:
                    stamp = time.strftime("%Y%m%dT%H%M%S")
                    for kept, suffix in (
                        (root / "browser-output.log", ""),
                        (root / "broker.log", "-broker"),
                    ):
                        if kept.is_file():
                            shutil.copyfile(
                                kept,
                                kept_output_dir / f"{cls.__name__}{suffix}-{stamp}.log",
                            )
                left = [record.command for record in kill_browsers_launched_under(root)]
                release_tree_acls(root)
                if temporary is not None:
                    temporary.cleanup()
                if left:
                    raise AssertionError(
                        f"{cls.__name__} left shared browsers running: {left}"
                    )

    def setUp(self) -> None:
        cls = type(self)
        self._created_sessions: list[str] = []
        self._shared_index = 0
        if cls.shared_broker:
            self._temporary: tempfile.TemporaryDirectory[str] | None = None
            self.root = cls._ensure_shared_root()
            cls._shared_test_counter += 1
            self._shared_index = cls._shared_test_counter
        else:
            self._temporary = harness_temporary_directory(os.environ)
            self.root = Path(self._temporary.name).resolve()
            self.addCleanup(self._cleanup_temporary)
        self.data_dir = self.root / "broker-data"
        self.runtime_dir = self.root / "broker-runtime"
        self.profile_dir = self.data_dir / "firefox-profile"
        self.journal_path = self.data_dir / JOURNAL_NAME
        if cls.shared_broker:
            self._clear_shared_files()
        self.pages = FixturePages(self.root)
        self.addCleanup(self.pages.close)
        self.browser_output = self.root / "browser-output.log"
        self.kept_output_dir = browser_output_dir()
        self.current_broker: BrokerProcess | None = cls.__dict__.get("_shared_process")

    def _clear_shared_files(self) -> None:
        shutil.rmtree(self.root / "fixture-pages", ignore_errors=True)
        shutil.rmtree(self.root / "uploads", ignore_errors=True)
        _clear_directory_contents(self.data_dir / "downloads")

    def _cleanup_temporary(self) -> None:
        if self._temporary is None:
            return
        release_tree_acls(self.root)
        self._temporary.cleanup()
        self._temporary = None

    def _reset_shared_sessions(self) -> bool:
        process = type(self).__dict__.get("_shared_process")
        if process is None:
            return True
        if not process.alive:
            return False
        for session in dict.fromkeys(self._created_sessions):
            tell_harness(self.socket_path, END_SESSION_OPERATION, session=session)
        report = self.cli(None, "detection", "report", "--json")
        if report.returncode != 0 or json.loads(report.stdout)["result"]["cooldowns"]:
            return False
        return tell_harness(self.socket_path, CHECK_BROWSER_OPERATION) == {
            "healthy": True
        }

    def tearDown(self) -> None:
        cls = type(self)
        self.pages.close()
        if cls.shared_broker:
            healthy = True
            if cls.__dict__.get("_shared_process") is not None:
                try:
                    healthy = self._reset_shared_sessions()
                except Exception:  # noqa: BLE001
                    healthy = False
            self._clear_shared_files()
            if not healthy:
                cls._teardown_shared_broker()
            return
        if self.kept_output_dir is not None:
            stamp = time.strftime("%Y%m%dT%H%M%S")
            for kept, suffix in (
                (self.browser_output, ""),
                (self.broker_log, "-broker"),
            ):
                if kept.is_file():
                    shutil.copyfile(
                        kept, self.kept_output_dir / f"{self.id()}{suffix}-{stamp}.log"
                    )
        self.assert_no_browser_left(self.root)
        self._cleanup_temporary()

    @property
    def socket_path(self) -> Path:
        return self.root / "broker.sock"

    @property
    def broker_log(self) -> Path:
        return self.root / "broker.log"

    def cli(
        self, session: str | None, *arguments: str
    ) -> subprocess.CompletedProcess[str]:
        return subprocess.run(
            [project_cli(), *arguments],
            text=True,
            capture_output=True,
            env=client_environment(self.socket_path, session),
            check=False,
            timeout=PROCESS_TIMEOUT,
        )

    def session_result(self, session: str, *arguments: str) -> dict[str, object]:
        if "--json" not in arguments:
            arguments = (*arguments, "--json")
        completed = self.cli(session, *arguments)
        self.assertEqual(0, completed.returncode, completed.stdout + completed.stderr)
        payload = json.loads(completed.stdout)
        self.assertEqual("succeeded", payload["status"], payload)
        return payload["result"]

    def session_error(self, session: str, *arguments: str) -> dict[str, object]:
        if "--json" not in arguments:
            arguments = (*arguments, "--json")
        completed = self.cli(session, *arguments)
        self.assertEqual(1, completed.returncode, completed.stdout + completed.stderr)
        payload = json.loads(completed.stdout)
        self.assertEqual("failed", payload["status"], payload)
        return payload["error"]

    def browsing_settings(self) -> BrowsingSettings:
        return BrowsingSettings(
            profile_dir=self.profile_dir,
            profile_authority_path=self.root / "profile-authority.json",
            ignore_https_errors=self.ignore_https_errors,
            disable_addons=self.disable_addons,
            idle_stop_seconds=self.private_idle_seconds,
            firefox_prefs=self.firefox_prefs,
            outside_network=isinstance(declaration_of(type(self)), PublicTarget),
            browser_output=(
                None if self.kept_output_dir is None else self.browser_output
            ),
        )

    def launch_environment(self) -> dict[str, str]:
        engine = self.engine.name
        settings = self.browsing_settings()
        prefs = write_private_json(
            self.root / "launch" / "firefox-prefs.json", launch_prefs(settings)
        )
        app_copy = shared_app_copy_for(self.engine.browser_dir)
        return {
            **isolated_environment(os.environ),
            ISOLATED_TEST_ROOT_ENV: str(self.root),
            "BETAKE_DATA_DIR": str(self.data_dir),
            "BETAKE_RUNTIME_DIR": str(self.runtime_dir),
            "BETAKE_SOCKET_PATH": str(self.socket_path),
            BROKER_ENGINE_ENV: engine.value,
            BROWSER_DIR_ENVS[engine]: str(self.engine.browser_dir),
            "BETAKE_SERVE_VIEW_ON_LOOPBACK": "1",
            "BETAKE_DISABLE_ADDONS": "1" if settings.disable_addons else "0",
            "BETAKE_FIREFOX_PREFS": str(prefs),
            "BETAKE_REFUSE_NONLOCAL_CONNECTIONS": (
                "0" if settings.outside_network else "1"
            ),
            **(
                {
                    "BETAKE_MACHINE_IDENTITY": str(
                        write_private_json(
                            self.root / "launch" / "machine-identity.json",
                            dict(SYNTHETIC_IDENTITY),
                        )
                    )
                }
                if engine is Engine.FIREFOX_PATCHED
                else {}
            ),
            "BETAKE_PRIVATE_IDLE_STOP_SECONDS": str(settings.idle_stop_seconds),
            **(
                {ADAPTER_COMMAND_ENV: os.environ[ADAPTER_COMMAND_ENV]}
                if os.environ.get(ADAPTER_COMMAND_ENV)
                else {}
            ),
            **(
                {RELEASE_LINE_ENV: os.environ[RELEASE_LINE_ENV]}
                if os.environ.get(RELEASE_LINE_ENV)
                else {}
            ),
            **(
                {}
                if app_copy is None
                else {"BETAKE_FIREFOX_APP_COPY_DIR": str(app_copy)}
            ),
            **(
                {}
                if settings.browser_output is None
                else {"BETAKE_BROWSER_OUTPUT": str(settings.browser_output)}
            ),
            **(
                {}
                if self.search_engines is None
                else {
                    "BETAKE_SEARCH_ENGINES": str(
                        write_private_json(
                            self.root / "launch" / "search-engines.json",
                            self.search_engines,
                        )
                    )
                }
            ),
        }

    def broker(self, *, start_browser: bool = True) -> BrokerProcess:
        cls = type(self)
        shared = cls.__dict__.get("_shared_process")
        if cls.shared_broker and shared is not None:
            self.current_broker = shared
            return shared
        self.current_broker = BrokerProcess(
            self.socket_path,
            self.broker_log,
            self.journal_path,
            {
                **self.launch_environment(),
                START_BROWSER_ENV: "1" if start_browser else "0",
            },
            kept=cls.shared_broker,
        )
        if cls.shared_broker:
            cls._shared_process = self.current_broker
        return self.current_broker

    def running_broker(self) -> BrokerProcess:
        broker = self.current_broker
        if broker is None:
            raise AssertionError("the test started no broker")
        return broker

    def start_broker(self) -> None:
        self.running_broker().start()

    def stop_broker(self) -> None:
        broker = self.running_broker()
        if not broker.kept:
            broker.stop()

    def browser_state(self) -> str:
        events = browser_events(self.journal_path)
        return events[-1][1] if events else "stopped"

    def browser_generation(self) -> int:
        events = browser_events(self.journal_path)
        return events[-1][2] if events else 0

    def session_name(self, label: str = "agent") -> str:
        if type(self).shared_broker:
            name = f"live-{self._shared_index}-{label}"
            self._created_sessions.append(name)
            return name
        return f"live-{label}"


class LookedRef(TypedDict):
    ref: str
    role: str
    name: str | None
    box: list[int]


def looked_refs(looked: Mapping[str, object]) -> list[LookedRef]:
    return cast("list[LookedRef]", looked["refs"])
