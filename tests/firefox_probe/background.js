"use strict";

async function waitFor(url) {
  for (;;) {
    const response = await fetch(url, { cache: "no-store" });
    if (response.status === 200) {
      return response.json();
    }
    await new Promise(resolve => setTimeout(resolve, 50));
  }
}

async function post(server, name, value) {
  await fetch(`${server}/report/${name}`, { method: "POST", body: JSON.stringify(value) });
}

async function run() {
  const config = JSON.parse(await browser.probe.config());
  if (!config.server) {
    return;
  }
  try {
    await post(config.server, "manifest", { text: await browser.probe.manifest() });
    const [tab] = await browser.tabs.query({ active: true, currentWindow: true });
    await browser.tabs.update(tab.id, { url: config.url });
    await waitFor(`${config.server}/await/ready`);
    const sent = await browser.probe.mouse(tab.id, config.steps || []);
    await post(config.server, "driver", { sent });
  } catch (error) {
    await post(config.server, "driver", { error: String(error && error.message || error) });
  }
}

run();
