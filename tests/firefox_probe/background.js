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
    const tab = await browser.tabs.create({ url: config.url, active: true });
    await waitFor(`${config.server}/await/ready`);
    const sent = await browser.probe.mouse(tab.id, config.steps || []);
    if (config.capture) {
      await post(config.server, "capture", await browser.probe.capture(tab.id));
    }
    await post(config.server, "driver", { sent });
  } catch (error) {
    await post(config.server, "driver", { error: String(error && error.message || error) });
  }
}

run();
