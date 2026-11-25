
({ known, found }) => {
  const positions = new Map();
  known.forEach((element, index) => {
    if (!positions.has(element)) positions.set(element, index);
  });
  return found.map((element) => positions.has(element) ? positions.get(element) : -1);
}
