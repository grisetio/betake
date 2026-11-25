
({ quietMs, maxMs }) => new Promise((resolve) => {
  let quietTimer = null;
  let observer = null;
  const finish = () => {
    if (observer !== null) observer.disconnect();
    clearTimeout(quietTimer);
    clearTimeout(limitTimer);
    resolve(null);
  };
  const limitTimer = setTimeout(finish, maxMs);
  const arm = () => {
    clearTimeout(quietTimer);
    quietTimer = setTimeout(finish, quietMs);
  };
  const begin = () => {
    observer = new MutationObserver(arm);
    observer.observe(document, {
      subtree: true,
      childList: true,
      attributes: true,
      characterData: true,
    });
    arm();
  };
  if (document.readyState === 'loading') {
    document.addEventListener('DOMContentLoaded', begin, { once: true });
  } else {
    begin();
  }
})
