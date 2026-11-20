
({ media, controls, root }) => {

  const backgroundOf = (node) => {
    const match = /url\(\s*(["']?)(.*?)\1\s*\)/.exec(getComputedStyle(node).backgroundImage);
    return match ? match[2] : null;
  };
  const drawsMedia = (node) => ['img', 'svg', 'canvas'].includes(node.localName)
    || (node.localName === 'video' && node.hasAttribute('poster'))
    || backgroundOf(node) !== null;
  const saveableMedia = (media, controls, root) => media.map((element) =>
    element.isConnected && element !== root
    && !controls.some((control) => control.contains(element))
    && !media.some((other) => other !== element && element.contains(other))
    && (drawsMedia(element) || Array.from(element.querySelectorAll('*')).some(drawsMedia)));

  return saveableMedia(media, controls, root);
}
