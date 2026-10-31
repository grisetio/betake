const facts = async () => {
  const data = navigator.userAgentData;
  let high = null;
  if (data) {
    try {
      high = await data.getHighEntropyValues(["platformVersion", "fullVersionList", "model", "architecture"]);
    } catch (error) {
      high = String(error);
    }
  }
  return {
    userAgent: navigator.userAgent,
    webdriver: navigator.webdriver,
    platform: navigator.platform,
    languages: navigator.languages,
    hardwareConcurrency: navigator.hardwareConcurrency,
    deviceMemory: navigator.deviceMemory,
    brands: data ? data.brands : null,
    high,
    timeZone: Intl.DateTimeFormat().resolvedOptions().timeZone,
  };
};
if (typeof ServiceWorkerGlobalScope !== "undefined" && self instanceof ServiceWorkerGlobalScope) {
  self.addEventListener("install", () => self.skipWaiting());
  self.addEventListener("activate", (event) => event.waitUntil(self.clients.claim()));
  self.addEventListener("message", (event) => {
    event.waitUntil(facts().then((value) => event.source.postMessage({ kind: "service", value })));
  });
} else if (typeof SharedWorkerGlobalScope !== "undefined" && self instanceof SharedWorkerGlobalScope) {
  self.addEventListener("connect", (event) => {
    const port = event.ports[0];
    facts().then((value) => port.postMessage({ kind: "shared", value }));
  });
} else {
  facts().then((value) => postMessage({ kind: "dedicated", value }));
}
