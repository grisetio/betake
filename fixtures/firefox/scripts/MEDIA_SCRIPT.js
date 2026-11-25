
(element) => {
  const base = document.baseURI;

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

  const describe = (node, self) => {
    const tag = node.localName;
    if (tag === 'img') {
      const picture = node.parentElement?.localName === 'picture' ? node.parentElement : null;
      const sources = picture
        ? [...picture.children].filter((child) => child.localName === 'source')
        : [];
      return {
        kind: 'image',
        base,
        src: node.getAttribute('src') || '',
        currentSrc: node.currentSrc || '',
        srcsets: [...sources.map((source) => source.getAttribute('srcset') || ''),
          node.getAttribute('srcset') || ''],
        layoutWidth: node.getBoundingClientRect().width,
      };
    }
    if (tag === 'svg') {
      return { kind: 'svg', markup: new XMLSerializer().serializeToString(node) };
    }
    if (tag === 'video') {
      const poster = node.getAttribute('poster');
      return poster ? { kind: 'poster', base, src: poster } : null;
    }
    if (tag === 'canvas') return { kind: 'canvas', self };
    const background = backgroundOf(node);
    return background ? { kind: 'background', base, src: background } : null;
  };
  const own = describe(element, true);
  if (own) return own;
  for (const node of element.querySelectorAll('img, svg, video, canvas')) {
    const found = describe(node, false);
    if (found) return found;
  }
  for (const node of element.querySelectorAll('*')) {
    const background = backgroundOf(node);
    if (background) return { kind: 'background', base, src: background };
  }
  return null;
}
