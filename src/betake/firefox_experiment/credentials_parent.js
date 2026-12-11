"use strict";

const betakeCredentialsModule = (() => {
  const SOFT_TOKEN = "security.webauth.webauthn_enable_softtoken";
  const USB_TOKEN = "security.webauth.webauthn_enable_usbtoken";
  const PROTOCOL = "ctap2";
  const TRANSPORT = "internal";
  const POLL_MS = 100;
  const LONGEST_MS = 120000;
  const MILLISECOND_EXPIRY = 1e11;

  const lazy = {};
  ChromeUtils.defineLazyGetter(lazy, "webauthn", () =>
    Cc["@mozilla.org/webauthn/service;1"].getService(Ci.nsIWebAuthnService)
  );

  const present = new Map();
  let saved = null;
  let counter = 0;

  const remember = () => {
    if (saved) {
      return;
    }
    saved = [SOFT_TOKEN, USB_TOKEN].map(name => [
      name,
      Services.prefs.prefHasUserValue(name) ? Services.prefs.getBoolPref(name) : null,
    ]);
    Services.prefs.setBoolPref(SOFT_TOKEN, true);
    Services.prefs.setBoolPref(USB_TOKEN, false);
  };

  const restore = () => {
    if (!saved || present.size > 0) {
      return;
    }
    for (const [name, value] of saved) {
      if (value === null) {
        Services.prefs.clearUserPref(name);
      } else {
        Services.prefs.setBoolPref(name, value);
      }
    }
    saved = null;
  };

  const forget = handle => {
    const entry = present.get(handle);
    if (!entry) {
      return false;
    }
    present.delete(handle);
    clearTimeout(entry.expiry);
    try {
      lazy.webauthn.removeVirtualAuthenticator(entry.id);
    } catch (error) {
      restore();
      return false;
    }
    restore();
    return true;
  };

  const text = (DriverError, value) => {
    if (typeof value !== "string" || value === "") {
      throw new DriverError("invalid_argument");
    }
    return value;
  };

  const signCount = (entry, credentialId) => {
    const found = lazy.webauthn
      .getCredentials(entry.id)
      .find(credential => credential.credentialId === credentialId);
    return found ? found.signCount : null;
  };

  const seconds = expiry => (expiry > MILLISECOND_EXPIRY ? expiry / 1000 : expiry);

  const commandsFor = (tabs, DriverError) => ({
    async passkey_add({ rpId, credentialId, userHandle, privateKey, signCount: count, ttlMs }) {
      remember();
      let id;
      try {
        id = lazy.webauthn.addVirtualAuthenticator(PROTOCOL, TRANSPORT, true, true, true, true);
      } catch (error) {
        restore();
        throw new DriverError("passkey_unavailable");
      }
      counter += 1;
      const handle = `passkey-${counter}`;
      const expiry = setTimeout(() => forget(handle), Math.min(Math.max(0, ttlMs), LONGEST_MS));
      present.set(handle, { id, expiry });
      try {
        lazy.webauthn.addCredential(
          id,
          text(DriverError, credentialId),
          true,
          text(DriverError, rpId),
          text(DriverError, privateKey),
          text(DriverError, userHandle),
          count
        );
      } catch (error) {
        forget(handle);
        throw new DriverError("passkey_unavailable");
      }
      return { authenticator: handle };
    },
    async passkey_used({ authenticator, credentialId, signCount: count, waitMs }) {
      const deadline = Date.now() + Math.min(Math.max(0, waitMs), LONGEST_MS);
      for (;;) {
        const entry = present.get(authenticator);
        if (!entry) {
          return { used: false };
        }
        const current = signCount(entry, credentialId);
        if (current !== null && current > count) {
          return { used: true };
        }
        if (Date.now() >= deadline) {
          return { used: false };
        }
        await new Promise(resolve => setTimeout(resolve, POLL_MS));
      }
    },
    async passkey_remove({ authenticator }) {
      return { removed: forget(authenticator) };
    },
    async cookies_read({ domain }) {
      return Services.cookies.getCookiesFromHost(text(DriverError, domain), {}).map(cookie => ({
        name: cookie.name,
        value: cookie.value,
        domain: cookie.host,
        path: cookie.path,
        expires: cookie.isSession ? null : seconds(cookie.expiry),
        secure: cookie.isSecure,
        httpOnly: cookie.isHttpOnly,
      }));
    },
  });

  return {
    commandsFor,
    api: class extends ExtensionAPI {
      onStartup() {}

      onShutdown() {
        for (const handle of [...present.keys()]) {
          forget(handle);
        }
      }

      getAPI() {
        return { betakeCredentials: {} };
      }
    },
  };
})();

function betakeCredentialsCommands(tabs, DriverError) {
  return betakeCredentialsModule.commandsFor(tabs, DriverError);
}

this.betakeCredentials = betakeCredentialsModule.api;
