async ({ fields, expected, totp, complete }) => {
  const wait = (ms) => new Promise((resolve) => setTimeout(resolve, ms));
  const normalize = complete && totp && fields.length === 1
    ? (text) => text.replace(/[ -]/g, '')
    : (text) => text;
  const matches = () => {
    if (fields.some((field) => !field.isConnected)) return null;
    const values = fields.map((field) => field.localName === 'input' || field.localName === 'textarea'
      ? field.value : field.textContent);
    return normalize(values.join('')) === normalize(expected);
  };
  if (!complete) await wait(25);
  const first = matches();
  if (!complete || first !== false) return first;
  await wait(40);
  return matches();
}
