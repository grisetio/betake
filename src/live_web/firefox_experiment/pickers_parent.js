"use strict";

const livewebPickersModule = (() => {
  const COLOR_PICKER_CONTRACT = "@mozilla.org/colorpicker;1";
  const COLOR_PICKER_CID = Components.ID("{1a516083-3291-42a0-a81a-bf05c9c00770}");

  class UnansweredColorPicker {
    QueryInterface = ChromeUtils.generateQI(["nsIColorPicker"]);

    init() {}

    open() {}
  }

  const replace = (contract, cid, Picker) => {
    const registrar = Components.manager.QueryInterface(Ci.nsIComponentRegistrar);
    const original = registrar.contractIDToCID(contract);
    const factory = {
      QueryInterface: ChromeUtils.generateQI(["nsIFactory"]),
      createInstance(iid) {
        return new Picker().QueryInterface(iid);
      },
    };
    registrar.registerFactory(cid, `live-web ${contract}`, contract, factory);
    return () => {
      registrar.unregisterFactory(cid, factory);
      registrar.registerFactory(original, "", contract, null);
    };
  };

  return {
    api: class extends ExtensionAPI {
      onStartup() {
        this.restore = replace(
          COLOR_PICKER_CONTRACT,
          COLOR_PICKER_CID,
          UnansweredColorPicker
        );
      }

      onShutdown(isAppShutdown) {
        if (this.restore && !isAppShutdown) {
          this.restore();
        }
      }

      getAPI() {
        return { livewebPickers: {} };
      }
    },
  };
})();

this.livewebPickers = livewebPickersModule.api;
