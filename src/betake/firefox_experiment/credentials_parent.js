"use strict";

const betakeCredentialsModule = (() => {
  const MILLISECOND_EXPIRY = 1e11;

  const text = (DriverError, value) => {
    if (typeof value !== "string" || value === "") {
      throw new DriverError("invalid_argument");
    }
    return value;
  };

  const seconds = expiry => (expiry > MILLISECOND_EXPIRY ? expiry / 1000 : expiry);

  const commandsFor = (tabs, DriverError) => ({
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

      onShutdown() {}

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
