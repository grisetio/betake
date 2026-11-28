pub const PAGES: &[(&str, &str)] = &[
    (
        "action-changes.html",
        r###"<html><head><title>Action Changes</title></head><body><p id="status">changes ready</p><a href="next.html">Go next</a><button id="delete">Delete</button><button id="reveal">Reveal</button><div id="revealed"></div><button id="rerender">Rerender</button><div id="slot"><button id="apply">Apply</button></div><button id="split">Split</button><div id="pair"><button id="share">Share</button></div><script>var banner = document.getElementById('status');function say(text) { banner.textContent = text; }document.getElementById('delete').onclick = function () {  say(confirm('Delete everything?') ? 'deleted' : 'kept');};document.getElementById('reveal').onclick = function () {  setTimeout(function () {    var area = document.getElementById('revealed');    ['Confirm', 'Dismiss'].forEach(function (label) {      var control = document.createElement('button');      control.textContent = label;      control.onclick = function () { say(label.toLowerCase()); };      area.appendChild(control);    });  }, 150);};function bindApply(control) {  control.onclick = function () { say('applied'); };}bindApply(document.getElementById('apply'));document.getElementById('rerender').onclick = function () {  var slot = document.getElementById('slot');  slot.innerHTML = '';  var fresh = document.createElement('button');  fresh.textContent = 'Apply';  bindApply(fresh);  slot.appendChild(fresh);};document.getElementById('split').onclick = function () {  var pair = document.getElementById('pair');  pair.innerHTML = '';  ['one', 'two'].forEach(function (id) {    var copy = document.createElement('button');    copy.textContent = 'Share';    copy.onclick = function () { say('shared ' + id); };    pair.appendChild(copy);  });};</script></body></html>"###,
    ),
    (
        "actions.html",
        r###"<html><head><title>Fixture Actions</title><style>body{width:1800px;height:1800px;margin:0;padding:20px}#pane{width:240px;height:180px;overflow:scroll}#pane-content{width:800px;height:700px}#shadow-host{position:fixed;left:calc(50% - 120px);top:calc(50% - 90px);width:240px;height:180px;z-index:2}#page-status{position:fixed;right:10px;top:10px}</style></head><body><p id="ready">actions ready</p><button id="click" type="button">Click target</button><button id="hover" type="button">Hover target</button><label><input id="toggle" type="checkbox"> Toggle</label><label for="fill">Fill input</label><input id="fill" value="seed"><label for="type">Type input</label><input id="type" value="start"><label for="press">Press input</label><input id="press"><label for="choice">Choice</label><select id="choice"><option value="one">One</option><option value="two">Two</option></select><div id="pane" role="region" aria-label="Scroll pane" tabindex="0"><div id="pane-content">pane content</div></div><div id="shadow-host" role="region" aria-label="Shadow scroll pane" tabindex="0"></div><p id="action-status">idle</p><p id="pane-status">pane-idle</p><p id="page-status">page-idle</p><script>const actionStatus=document.getElementById('action-status');document.getElementById('click').addEventListener('click',()=>{actionStatus.textContent='clicked';});document.getElementById('hover').addEventListener('mouseover',()=>{actionStatus.textContent='hovered';});document.getElementById('toggle').addEventListener('change',event=>{actionStatus.textContent=event.target.checked?'checked':'unchecked';});document.getElementById('press').addEventListener('keydown',event=>{if(event.key==='Enter')actionStatus.textContent='pressed';});document.getElementById('choice').addEventListener('change',event=>{actionStatus.textContent='selected-'+event.target.value;});function reportMovement(position,status,prefix,x,y){const deadline=performance.now()+1000;function check(){const current=position(),dx=current.x-x,dy=current.y-y;if(dx!==0||dy!==0){status.textContent=prefix+'-'+(Math.abs(dx)>Math.abs(dy)?(dx>0?'right':'left'):(dy>0?'down':'up'));return;}if(performance.now()<deadline){setTimeout(check,50);return;}status.textContent=prefix+'-no-move';}setTimeout(check,50);}function resting(position){let rest=position(),wheeled=-Infinity;setInterval(()=>{if(performance.now()-wheeled>300)rest=position();},50);return()=>{wheeled=performance.now();return rest;};}const pane=document.getElementById('pane');const paneStatus=document.getElementById('pane-status');pane.scrollLeft=200;pane.scrollTop=200;const paneRest=resting(()=>({x:pane.scrollLeft,y:pane.scrollTop}));pane.addEventListener('wheel',event=>{const {x,y}=paneRest();reportMovement(()=>({x:pane.scrollLeft,y:pane.scrollTop}),paneStatus,'pane',x,y);});const shadowHost=document.getElementById('shadow-host');const shadowRoot=shadowHost.attachShadow({mode:'open'});shadowRoot.innerHTML='<style>html,body{margin:0}'+'#shadow-pane{width:240px;height:180px;overflow:scroll}'+'#shadow-content{width:800px;height:700px}</style>'+'<div id="shadow-pane"><div id="shadow-content">'+'shadow pane content</div></div>';const shadowPane=shadowRoot.getElementById('shadow-pane');shadowPane.scrollLeft=200;shadowPane.scrollTop=200;const pageStatus=document.getElementById('page-status');const pageRest=resting(()=>({x:window.scrollX,y:window.scrollY}));window.addEventListener('wheel',event=>{if(pane.contains(event.target))return;const {x,y}=pageRest();reportMovement(()=>({x:window.scrollX,y:window.scrollY}),pageStatus,'page',x,y);});</script></body></html>"###,
    ),
    (
        "after-target.html",
        r###"<html><body><p>after target</p></body></html>"###,
    ),
    (
        "before-target.html",
        r###"<html><body><p>before target</p></body></html>"###,
    ),
    (
        "child.html",
        r###"<html><body><p>child frame</p></body></html>"###,
    ),
    (
        "closed-shadow-route.html",
        r###"<html><head><style>html,body{margin:0;min-height:1800px}#shadow-cover{position:fixed;inset:0;display:block}</style></head><body><div id="shadow-cover"></div><p id="ready">shadow route exhaustion ready</p><script>const host=document.getElementById('shadow-cover');const root=host.attachShadow({mode:'closed'});root.innerHTML='<style>html,body{margin:0}'+'#pane{width:100vw;height:100vh;overflow:scroll}'+'#content{width:2000px;height:2000px}</style>'+'<div id="pane"><div id="content">covered</div></div>';const pane=root.getElementById('pane');pane.scrollLeft=200;pane.scrollTop=200;</script></body></html>"###,
    ),
    (
        "delayed.html",
        r###"<html><head><title>Fixture Delayed</title></head><body><p id="flip">before</p><script>setTimeout(function () {  document.getElementById('flip').textContent = 'after';}, 300);</script></body></html>"###,
    ),
    (
        "detach.html",
        r###"<html><body><p id="status">waiting</p><button id="remove">Remove me</button><button id="hide">Hide me</button><script>function released(name,then){const start=()=>{const signal=new Image();signal.onload=then;signal.src='/release?name='+encodeURIComponent(name);};if(document.readyState==='complete'){start();}else{addEventListener('load',start,{once:true});}}released('detach', function () {  document.getElementById('remove').remove();  document.getElementById('hide').style.display = 'none';  document.getElementById('status').textContent = 'changed';});</script></body></html>"###,
    ),
    (
        "frame-local/frame-target.html",
        r###"<html><body><p>frame target</p></body></html>"###,
    ),
    (
        "frame-local/url-links-frame.html",
        r###"<html><body><a href="frame-target.html">Frame relative</a></body></html>"###,
    ),
    (
        "frame-order.html",
        r###"<html><body><a href="#before">Before</a><iframe src="rich-child.html"></iframe><a href="#after">After</a></body></html>"###,
    ),
    (
        "frameset-frame.html",
        r###"<html><frameset rows="*"><frame src="about:blank"></frameset></html>"###,
    ),
    (
        "hard-bounds.html",
        r###"<html><head><title>Hard Output Bounds</title></head><body><p>hard bounds ready</p><div id="payload"></div><script>document.getElementById('payload').textContent='x'.repeat(16*1024*1024+1);</script></body></html>"###,
    ),
    (
        "hard-link-bounds.html",
        r###"<html><head><title>Hard Link Bounds</title></head><body><a id="oversized" href="https://example.test/">Oversized link</a><script>document.getElementById('oversized').setAttribute('href','https://example.test/'+ 'x'.repeat(16*1024*1024+1));</script></body></html>"###,
    ),
    (
        "index.html",
        r###"<html><head><title>Fixture Index</title></head><body><h1>index</h1><p>before frame</p><iframe src="child.html"></iframe><p>after frame</p><a href="next.html">next</a></body></html>"###,
    ),
    (
        "input-sequence.html",
        r###"<html><head><title>Input Sequence</title></head><body><p>sequence ready</p><button id="record" type="button">Record input</button><p id="status">clicks 0</p><script>const id=new URLSearchParams(location.search).get('id');let count=0;function record(value){const request=new XMLHttpRequest();request.open('GET','/input-event?value='+encodeURIComponent(value),false);request.send();}document.getElementById('record').addEventListener('click',()=>{record(id+':start');const deadline=performance.now()+1000;while(performance.now()<deadline){}count+=1;document.getElementById('status').textContent='clicks '+count;record(id+':end');});</script></body></html>"###,
    ),
    (
        "linker.html",
        r###"<html><head><title>Fixture Linker</title></head><body><a href="next.html">Go next</a></body></html>"###,
    ),
    (
        "markers.html",
        r###"<html><body><h1>Marker Check</h1><ul><li>stable</li></ul></body></html>"###,
    ),
    (
        "next.html",
        r###"<html><head><title>Fixture Next</title></head><body><h1>next</h1></body></html>"###,
    ),
    (
        "popup-target.html",
        r###"<html><head><title>Popup Target</title></head><body><p>popup target</p></body></html>"###,
    ),
    (
        "popup.html",
        r###"<html><head><title>Popup Opener</title></head><body><p>popup ready</p><button id="open" type="button">Open popup</button><script>document.getElementById('open').addEventListener('click',()=>{window.open('popup-target.html','_blank');});</script></body></html>"###,
    ),
    (
        "profile-state.html",
        r###"<html><head><title>Profile State</title></head><body><p id="status">loading</p><script>const prior=localStorage.getItem('betake-auth-state');if(prior===null){localStorage.setItem('betake-auth-state','stored');document.cookie='betake_auth=stored; Max-Age=86400; SameSite=Lax';document.getElementById('status').textContent='profile state seeded';}else{document.getElementById('status').textContent=document.cookie.includes('betake_auth=stored')?'profile state restored':'profile cookie missing';}</script></body></html>"###,
    ),
    (
        "recovery.html",
        r###"<html><head><title>Fixture Recovery</title></head><body><p id="ready">recovery ready</p><label for="native">Native choice</label><select id="native"><option value="one">One</option><option value="two">Two</option></select><button id="custom" type="button" role="combobox" aria-label="Custom choice" aria-expanded="false">Custom choice</button><button id="plain" type="button">Plain button</button><p id="status">idle</p><script>document.getElementById('native').addEventListener('change',event=>{document.getElementById('status').textContent='selected-'+event.target.value;});document.getElementById('custom').addEventListener('click',()=>{document.getElementById('status').textContent='custom-clicked';});</script></body></html>"###,
    ),
    (
        "replacement.html",
        r###"<html><body><a id="replaceable" href="before-target.html">Replaceable</a><p id="status">before replacement</p><script>function released(name,then){const start=()=>{const signal=new Image();signal.onload=then;signal.src='/release?name='+encodeURIComponent(name);};if(document.readyState==='complete'){start();}else{addEventListener('load',start,{once:true});}}released('replacement', function () {  const old = document.getElementById('replaceable');  const replacement = document.createElement('a');  replacement.id = 'replaceable';  replacement.href = 'after-target.html';  replacement.textContent = 'Replaceable';  old.replaceWith(replacement);  document.getElementById('status').textContent = 'after replacement';});</script></body></html>"###,
    ),
    (
        "rich-child.html",
        r###"<html><body><button id="child-action" type="button">Child action</button><p><a href="next.html">Child link</a></p><script>document.getElementById('child-action').addEventListener('click',event=>{event.target.textContent='child clicked';});</script></body></html>"###,
    ),
    (
        "rich.html",
        r###"<html><head><title>Fixture Controls</title></head><body><div id="load-status">loading</div><nav><p><a href="next.html">Docs</a></p><p><a href="index.html">Home</a></p></nav><h1>Fixture Controls</h1><div><label for="email">Email</label><input id="email" type="text" value="seeded@example.test"></div><div><label for="pwd">Password</label><input id="pwd" type="password" value="seeded-secret"></div><input type="hidden" name="token" value="secret-token" aria-label="Internal token"><button type="button">Save</button><ul><li>first item</li><li>second item</li></ul><article aria-label="Profile"><p>Profile body text</p></article><table><tr><td>R1C1</td></tr></table><iframe src="rich-child.html"></iframe><iframe src="/frameset-frame.html"></iframe><script>window.addEventListener('load', function () {  document.getElementById('load-status').textContent = 'frames ready';  const observer = new MutationObserver(function () {    const request = new XMLHttpRequest();    request.open('GET', '/mutation-event?event=dom-mutation', false);    request.send();  });  observer.observe(document, {subtree:true, childList:true, attributes:true, characterData:true});  window.addEventListener('pagehide', () => observer.disconnect(), {once:true});  const ready = new XMLHttpRequest();  ready.open('GET', '/mutation-event?event=observer-ready', false);  ready.send();});</script></body></html>"###,
    ),
    (
        "shadow-route-exhausted.html",
        r###"<html><head><style>html,body{margin:0;min-height:1800px}#shadow-cover{position:fixed;inset:0;display:block}</style></head><body><div id="shadow-cover"></div><p id="ready">shadow route exhaustion ready</p><script>const host=document.getElementById('shadow-cover');const root=host.attachShadow({mode:'open'});root.innerHTML='<style>html,body{margin:0}'+'#pane{width:100vw;height:100vh;overflow:scroll}'+'#content{width:2000px;height:2000px}</style>'+'<div id="pane"><div id="content">covered</div></div>';const pane=root.getElementById('pane');pane.scrollLeft=200;pane.scrollTop=200;</script></body></html>"###,
    ),
    (
        "swapped-input.html",
        r###"<html><head><title>Fixture Swapped Input</title><style>body{margin:0}.at{position:absolute;left:40px;width:240px}input{width:220px;height:24px}iframe{height:60px;border:0}</style></head><body><p id="ready">swap ready</p><div class="at" style="top:60px" role="combobox" aria-label="Replaced"><input id="replaced" aria-label="Replaced field"></div><div id="handed-box" class="at" style="top:120px" role="combobox" aria-label="Handed" aria-controls="handed-popup" aria-expanded="false"><input id="handed" aria-label="Handed field"></div><div class="at" style="top:180px"><input id="leaving" aria-label="Leaving field"></div><div class="at" style="top:240px"><input id="framing" aria-label="Framing field"></div><div id="handed-popup" class="at" style="top:300px" role="dialog" hidden><input id="handed-search" aria-label="Handed search"></div><div class="at" style="top:360px"><input id="unrelated" aria-label="Unrelated field"></div><iframe id="frame" class="at" style="top:420px" srcdoc="<input id=inner aria-label=Inner>"></iframe><script>(()=>{const at=id=>document.getElementById(id);at('replaced').addEventListener('focus',()=>{const twin=document.createElement('input');twin.setAttribute('aria-label','Replacement field');at('replaced').replaceWith(twin);twin.focus();},{once:true});at('handed').addEventListener('focus',()=>{at('handed-box').setAttribute('aria-expanded','true');at('handed-popup').hidden=false;at('handed-search').focus();});at('leaving').addEventListener('focus',()=>at('unrelated').focus());at('framing').addEventListener('focus',()=>at('frame').contentDocument.getElementById('inner').focus());})();</script></body></html>"###,
    ),
    (
        "swapped-refusals.html",
        r###"<html><head><title>Fixture Swapped Refusals</title><style>body{margin:0}.at{position:absolute;left:40px;width:240px}.far{position:absolute;left:600px;width:240px}input{width:220px;height:24px}</style></head><body><p id="ready">refusals ready</p><input id="to-password" class="at" style="top:60px" aria-label="Text to password"><input id="to-text" class="at" style="top:110px" type="password" aria-label="Password to text"><input id="to-time" class="at" style="top:160px" type="date" aria-label="Date to time"><div class="at" style="top:210px;width:520px" role="combobox" aria-label="Wrapped" aria-expanded="true" aria-controls="wrapped-popup"><input id="wrapped" aria-label="Wrapped field"><input id="wrapper-other" style="margin-left:40px" aria-label="Wrapper other"></div><div id="wrapped-popup" class="far" style="top:210px" role="listbox"><div role="option">Wrapped option</div></div><div class="at" style="top:310px" role="combobox" aria-label="Several" aria-expanded="true" aria-controls="several-a several-b"><input id="several" aria-label="Several field"></div><div id="several-a" class="far" style="top:310px" role="dialog"><input id="several-search" aria-label="Several search"></div><div id="several-b" class="far" style="top:360px" role="listbox"><div role="option">Several option</div></div><div class="at" style="top:410px" role="combobox" aria-label="Shadow" aria-expanded="true" aria-controls="shadow-popup"><input id="shadow" aria-label="Shadow field"></div><div id="shadow-host" class="far" style="top:410px"></div><input id="kept" class="at" style="top:460px" aria-label="Kept field"><input id="overlay" class="at" style="top:460px" aria-label="Overlay field"><input id="wandering" class="at" style="top:510px" aria-label="Wandering field"><input id="wandered" class="far" style="top:510px" aria-label="Wandered field"><input id="pressed" class="at" style="top:560px" aria-label="Press field"><input id="log" class="far" style="top:60px" readonly aria-label="Key log"><script>(()=>{const at=id=>document.getElementById(id);const swap=(id,label,type)=>at(id).addEventListener('focus',()=>{const twin=document.createElement('input');twin.className='at';twin.style.top=at(id).style.top;if(type)twin.type=type;twin.setAttribute('aria-label',label);at(id).replaceWith(twin);twin.focus();},{once:true});swap('to-password','Password twin','password');swap('to-text','Text twin','text');swap('to-time','Time twin','time');swap('pressed','Press twin','text');at('wrapped').addEventListener('focus',()=>at('wrapper-other').focus());at('several').addEventListener('focus',()=>at('several-search').focus());const shadow=at('shadow-host').attachShadow({mode:'open'});shadow.innerHTML='<div id="shadow-popup" role="dialog"><input aria-label="Shadow search"></div>';at('shadow').addEventListener('focus',()=>shadow.querySelector('input').focus());at('overlay').addEventListener('mousedown',event=>{event.preventDefault();at('overlay').remove();});at('wandering').addEventListener('click',()=>setTimeout(()=>at('wandered').focus(),90));document.addEventListener('keydown',event=>{at('log').value+=event.key;},true);at('kept').focus();})();</script></body></html>"###,
    ),
    (
        "titles/deferred-title.js",
        r###"document.title = "Fixture Title From Script";"###,
    ),
    (
        "titles/deferred.html",
        r###"<html><head><title>Fixture Title</title><script defer src="deferred-title.js"></script></head><body><p>deferred</p></body></html>"###,
    ),
    (
        "titles/empty.html",
        r###"<html><head><title></title></head><body><p>empty</p></body></html>"###,
    ),
    (
        "titles/markup.html",
        r###"<html><head><title>Fixture Title</title></head><body><p>markup</p></body></html>"###,
    ),
    (
        "titles/untitled.html",
        r###"<html><head></head><body><p>untitled</p></body></html>"###,
    ),
    (
        "url-links.html",
        r###"<html><body><a href="next.html">Top relative</a><div role="link">No destination</div><iframe src="frame-local/url-links-frame.html"></iframe></body></html>"###,
    ),
];

pub const DIRECTORIES: &[&str] = &["frame-local", "titles"];

pub const TURNSTILE_FRAME_DOCUMENT: &str = r###"<html><body style="margin:0"><div id="widget"></div><script>const next=new URLSearchParams(location.search).get('next');const shadow=document.getElementById('widget').attachShadow({mode:'closed'});const panel='<div style="box-sizing:border-box;height:65px;border:1px solid #ccc;display:flex;align-items:center">';shadow.innerHTML=panel+'<span style="margin-left:16px">Verifying...</span></div>';setTimeout(function(){shadow.innerHTML=panel+'<label style="display:flex;align-items:center;margin-left:16px"><input type="checkbox" style="width:24px;height:24px;margin:0"><span>Verify you are human</span></label></div>';shadow.querySelector('input').addEventListener('change',function(){fetch('/challenge/turnstile-clicked').finally(function(){if(next){window.top.location.href=next;}});});},400);</script></body></html>"###;

pub const RELEASED_SCRIPT: &str = r###"function released(name,then){const start=()=>{const signal=new Image();signal.onload=then;signal.src='/release?name='+encodeURIComponent(name);};if(document.readyState==='complete'){start();}else{addEventListener('load',start,{once:true});}}"###;
