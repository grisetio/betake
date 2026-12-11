({ rules }) => {
  const TEXT_TYPES = ['text', 'email', 'tel', 'number', ''];
  const typeGetters = Object.assign(Object.create(null), {
    button: Object.getOwnPropertyDescriptor(HTMLButtonElement.prototype, 'type').get,
    input: Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'type').get,
  });
  const typed = (element) => {
    try {
      return typeGetters[element.localName].call(element);
    } catch (error) {
      return null;
    }
  };
  const typeOf = (element) => element.localName === 'input'
    ? (typed(element) || 'foreign')
    : element.localName;
  const autocomplete = (element) => (element.getAttribute('autocomplete') || '').trim().toLowerCase();
  const words = (element) => ['name', 'id', 'aria-label', 'placeholder', 'title']
    .map((name) => element.getAttribute(name) || '').join(' ').toLowerCase();
  const visible = (element) => {
    if (!element.isConnected || element.disabled) return false;
    const style = getComputedStyle(element);
    const rect = element.getBoundingClientRect();
    return style.display !== 'none' && style.visibility === 'visible'
      && element.getClientRects().length > 0 && rect.width >= 1 && rect.height >= 1;
  };
  const fillable = (element) => visible(element) && !element.readOnly;
  const found = { username: null, password: null, totp: null, submit: null };
  for (const rule of rules) {
    if (found[rule.purpose]) continue;
    let element = null;
    try {
      element = document.querySelector(rule.selector);
    } catch (error) {
      element = null;
    }
    if (element && (rule.purpose === 'submit' ? visible : fillable)(element)) found[rule.purpose] = element;
  }
  const fields = [...document.querySelectorAll('input, textarea')].filter(fillable);
  const textual = (element) => element.localName === 'textarea' || TEXT_TYPES.includes(typeOf(element));
  if (!found.password) {
    found.password = fields.find((element) => typeOf(element) === 'password'
      && autocomplete(element) !== 'new-password') || null;
  }
  const codeWords = /(otp|totp|2fa|mfa|one.?time|verification.?code|auth(entication)?.?code|security.?code|passcode)/;
  if (!found.totp) {
    found.totp = fields.find((element) => autocomplete(element) === 'one-time-code') || fields.find(
      (element) => textual(element) && element !== found.password && codeWords.test(words(element))
    ) || null;
  }
  if (!found.username) {
    const candidates = fields.filter((element) => textual(element) && element !== found.totp);
    found.username = candidates.find((element) => ['username', 'email', 'webauthn'].some(
      (token) => autocomplete(element).split(/\s+/).includes(token)
    )) || candidates.find((element) => typeOf(element) === 'email')
      || candidates.find((element) => /(user|login|email|account|identifier)/.test(words(element)))
      || (found.password
        ? candidates.filter((element) => element.form === found.password.form
          && (element.compareDocumentPosition(found.password) & Node.DOCUMENT_POSITION_FOLLOWING))
          .pop()
        : undefined)
      || null;
  }
  if (!found.submit) {
    const field = found.password || found.totp || found.username;
    const scope = field && field.form ? field.form : document;
    const buttons = [...scope.querySelectorAll(
      'button, input[type=submit], input[type=image], [role=button]'
    )].filter(visible);
    const submitWords = /(sign.?in|log.?in|next|continue|verify|submit)/;
    const label = (element) => `${element.textContent || ''} ${element.value || ''} ${words(element)}`.toLowerCase();
    found.submit = buttons.find((element) => (element.localName === 'button'
      && typed(element) === 'submit')
      || (element.localName === 'input' && field && element.form === field.form))
      || buttons.find((element) => submitWords.test(label(element))) || null;
  }
  const text = (document.body ? document.body.innerText : '').slice(0, 20000).toLowerCase();
  let challenge = null;
  if (found.totp && !found.password) {
    challenge = /(we sent|we've sent|was sent|sent (you )?a code|sent to|text message|sms|check your (email|inbox|phone for a code)|emailed)/.test(text)
      ? 'delivered_code'
      : 'totp';
  } else if (!found.password && !found.username) {
    if (/(approve (the|this) (sign.?in|request)|push notification|check your (phone|device)|tap (yes|approve)|waiting for (your )?approval|confirm (it|this|the sign.?in) on your)/.test(text)) {
      challenge = 'app_push';
    }
  }
  return { ...found, challenge };
}
