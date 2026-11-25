
({ quietMs, maxMs }) => new Promise((resolve) => {
  const finite = (animation) => {
    const timing = animation.effect && animation.effect.getComputedTiming();
    return animation.playState === 'running' && timing
      && Number.isFinite(timing.endTime);
  };
  let quietTimer = null;
  const observer = new MutationObserver(() => arm());
  const limitTimer = setTimeout(() => finish(), maxMs);
  const finish = () => {
    observer.disconnect();
    clearTimeout(quietTimer);
    clearTimeout(limitTimer);
    resolve(null);
  };
  const arm = () => {
    clearTimeout(quietTimer);
    quietTimer = setTimeout(() => {
      const running = document.getAnimations().filter(finite);
      if (running.length === 0) {
        finish();
        return;
      }
      Promise.all(running.map((animation) => animation.finished.catch(() => null)))
        .then(() => arm());
    }, quietMs);
  };
  observer.observe(document, {
    subtree: true, childList: true, attributes: true, characterData: true,
  });
  arm();
})
