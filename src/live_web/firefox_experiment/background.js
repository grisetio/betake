"use strict";

const EXPERIMENTS_REFUSED = "live-web-driver: experiments refused";

if (typeof browser.liveweb === "undefined") {
  dump(`${EXPERIMENTS_REFUSED}\n`);
}
