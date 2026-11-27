globalThis.betakeAria = betakeAria;
globalThis.betakePage = betakePage;
globalThis.betakeLab = (() => {
  const held = new WeakMap();
  globalThis.browser = {
    runtime: {
      getFrameId: element => held.get(element) ?? -1,
    },
  };

  const own = (frames, owners) => {
    owners.forEach((owner, index) => {
      if (owner instanceof Element) {
        held.set(owner, frames[index]);
      }
    });
  };

  const wellFormed = value => {
    if (typeof value === "string") {
      return value.toWellFormed();
    }
    if (Array.isArray(value)) {
      return value.map(wellFormed);
    }
    if (value !== null && typeof value === "object") {
      return Object.fromEntries(
        Object.entries(value).map(([key, item]) => [key.toWellFormed(), wellFormed(item)])
      );
    }
    return value;
  };

  const sent = outcome =>
    outcome !== null && typeof outcome === "object" && typeof outcome.then === "function"
      ? outcome.then(wellFormed)
      : wellFormed(outcome);

  return { own, sent };
})();
