
({ around, margin, maxMs }) => new Promise((resolve) => {
  const box = around.getBoundingClientRect();
  const near = (animation) => {
    const effect = animation.effect;
    const timing = effect && effect.getComputedTiming();
    if (animation.playState !== 'running' || !timing
      || !Number.isFinite(timing.endTime) || !effect.target) return false;
    const rect = effect.target.getBoundingClientRect();
    return rect.right >= box.left - margin && rect.left <= box.right + margin
      && rect.bottom >= box.top - margin && rect.top <= box.bottom + margin;
  };
  const running = around.isConnected
    ? document.getAnimations().filter(near) : [];
  if (running.length === 0) {
    resolve(true);
    return;
  }
  const limit = setTimeout(() => resolve(false), maxMs);
  Promise.all(running.map((animation) => animation.finished.catch(() => null)))
    .then(() => {
      clearTimeout(limit);
      resolve(true);
    });
})
