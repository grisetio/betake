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

function loaded(tabId) {
  return new Promise(resolve => {
    const listener = (updatedId, change) => {
      if (updatedId === tabId && change.status === "complete") {
        browser.tabs.onUpdated.removeListener(listener);
        resolve();
      }
    };
    browser.tabs.onUpdated.addListener(listener);
  });
}

async function openTabs(urls) {
  const [first] = await browser.tabs.query({ currentWindow: true, active: true });
  let opened = 0;
  for (const url of urls) {
    const tab = opened === 0 && first
      ? await browser.tabs.update(first.id, { url })
      : await browser.tabs.create({ url, active: false });
    await loaded(tab.id);
    opened += 1;
  }
  return opened;
}

async function watchDialogs(times) {
  const started = Date.now();
  const samples = [];
  for (const at of times) {
    await new Promise(resolve => setTimeout(resolve, Math.max(0, at - (Date.now() - started))));
    samples.push({ at, ...(await browser.probe.dialogs()) });
  }
  return samples;
}

async function runPages(server, pages) {
  const [tab] = await browser.tabs.query({ currentWindow: true, active: true });
  for (const page of pages) {
    await browser.tabs.update(tab.id, { url: page.url });
    if (page.driver) {
      await waitFor(`${server}/await/${page.ready}`);
      const sent = page.steps.length ? await browser.probe.mouse(tab.id, page.steps) : 0;
      await post(server, page.driver, { sent });
    }
    for (const name of page.reports) {
      await waitFor(`${server}/await/${name}`);
    }
  }
  return { pages: pages.length, windows: (await browser.windows.getAll()).length };
}

async function run() {
  const config = JSON.parse(await browser.probe.config());
  if (!config.server) {
    return;
  }
  if (config.pages) {
    try {
      await post(config.server, "identity-fonts", config.identityFonts);
      await post(config.server, "plan", await runPages(config.server, config.pages));
    } catch (error) {
      await post(config.server, "plan", { error: String(error && error.message || error) });
    }
    return;
  }
  try {
    await post(config.server, "manifest", { text: await browser.probe.manifest() });
    if (config.dialogsAt) {
      await post(config.server, "dialogs", await watchDialogs(config.dialogsAt));
      return;
    }
    if (config.tabs) {
      await post(config.server, "tabs", { opened: await openTabs(config.tabs) });
      return;
    }
    const tab = await browser.tabs.create({ url: config.url, active: true });
    await waitFor(`${config.server}/await/ready`);
    const sent = await browser.probe.mouse(tab.id, config.steps || []);
    if (config.capture) {
      await post(config.server, "capture", await browser.probe.capture(tab.id));
    }
    if (config.encode) {
      await post(
        config.server,
        "encode",
        await browser.probe.encode(tab.id, { ...config.encode, server: config.server })
      );
    }
    await post(config.server, "driver", { sent });
  } catch (error) {
    await post(config.server, "driver", { error: String(error && error.message || error) });
  }
}

run();
