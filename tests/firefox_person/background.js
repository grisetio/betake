"use strict";

const IDLE_MS = 50;

const sleep = ms => new Promise(resolve => setTimeout(resolve, ms));

async function tabShowing(url) {
  const tabs = await browser.tabs.query({});
  const showing = tabs.filter(tab => tab.url === url).sort((left, right) => right.id - left.id);
  if (!showing.length) {
    throw new Error(`no tab shows ${url}`);
  }
  return showing[0].id;
}

async function perform(command) {
  switch (command.action) {
    case "open":
      return browser.person.openTabAndType(command.url);
    case "type":
      return browser.person.type(await tabShowing(command.at), command.url);
    case "reload":
      return browser.person.reload(await tabShowing(command.at), command.url);
    case "update": {
      const tabId = await tabShowing(command.at);
      const done = browser.person.awaitLoad(tabId, command.url);
      await browser.tabs.update(tabId, { url: command.url });
      return done;
    }
    default:
      return browser.person.command(await tabShowing(command.at), command.action, command.url);
  }
}

async function run() {
  const server = await browser.person.server();
  if (!server) {
    return;
  }
  let finished = 0;
  for (;;) {
    let command = null;
    try {
      const response = await fetch(`${server}/next`, { cache: "no-store" });
      if (response.status === 200) {
        command = await response.json();
      }
    } catch (error) {}
    if (command === null || command.id <= finished) {
      await sleep(IDLE_MS);
      continue;
    }
    finished = command.id;
    let outcome;
    try {
      outcome = { value: (await perform(command)) ?? null };
    } catch (error) {
      outcome = { error: String((error && error.message) || error) };
    }
    await fetch(`${server}/done`, {
      method: "POST",
      body: JSON.stringify({ id: command.id, ...outcome }),
    });
  }
}

run();
