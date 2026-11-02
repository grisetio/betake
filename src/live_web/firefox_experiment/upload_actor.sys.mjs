const FILE_PICKER_CONTRACT = "@mozilla.org/filepicker;1";
const PROXY_CONTRACT = "@mozilla.org/content/filepicker;1";
const ANSWERING_CID = Components.ID("{031ecb4e-ce53-4d85-8e88-0bf2b6bc402d}");
const PICK_DELAY_MS = [700, 1500];

const lazy = {};
ChromeUtils.defineESModuleGetters(lazy, {
  setTimeout: "resource://gre/modules/Timer.sys.mjs",
});

const armed = new Map();
let answering = false;

const between = ([low, high]) => low + Math.random() * (high - low);

const fileType = name => {
  const dot = name.lastIndexOf(".");
  if (dot < 1) {
    return "";
  }
  try {
    return Cc["@mozilla.org/mime;1"]
      .getService(Ci.nsIMIMEService)
      .getTypeFromExtension(name.slice(dot + 1));
  } catch (error) {
    return "";
  }
};

class AnsweringFilePicker {
  constructor(real) {
    this.QueryInterface = ChromeUtils.generateQI(["nsIFilePicker"]);
    this.real = real;
    this.context = null;
    this.chosen = null;
  }

  init(context, title, mode) {
    this.context = context;
    this.real.init(context, title, mode);
  }

  appendFilters(mask) {
    this.real.appendFilters(mask);
  }

  appendFilter(title, filter) {
    this.real.appendFilter(title, filter);
  }

  appendRawFilter(filter) {
    this.real.appendRawFilter(filter);
  }

  isModeSupported(mode) {
    return this.real.isModeSupported(mode);
  }

  get defaultString() {
    return this.real.defaultString;
  }

  set defaultString(value) {
    this.real.defaultString = value;
  }

  get defaultExtension() {
    return this.real.defaultExtension;
  }

  set defaultExtension(value) {
    this.real.defaultExtension = value;
  }

  get filterIndex() {
    return this.real.filterIndex;
  }

  set filterIndex(value) {
    this.real.filterIndex = value;
  }

  get displayDirectory() {
    return this.real.displayDirectory;
  }

  set displayDirectory(value) {
    this.real.displayDirectory = value;
  }

  get displaySpecialDirectory() {
    return this.real.displaySpecialDirectory;
  }

  set displaySpecialDirectory(value) {
    this.real.displaySpecialDirectory = value;
  }

  get addToRecentDocs() {
    return this.real.addToRecentDocs;
  }

  set addToRecentDocs(value) {
    this.real.addToRecentDocs = value;
  }

  get okButtonLabel() {
    return this.real.okButtonLabel;
  }

  set okButtonLabel(value) {
    this.real.okButtonLabel = value;
  }

  get capture() {
    return this.real.capture;
  }

  set capture(value) {
    this.real.capture = value;
  }

  get mode() {
    return this.real.mode;
  }

  get file() {
    return this.chosen ? null : this.real.file;
  }

  get fileURL() {
    return this.chosen ? null : this.real.fileURL;
  }

  get files() {
    return this.chosen ? [].values() : this.real.files;
  }

  get domFileOrDirectory() {
    return this.chosen ?? this.real.domFileOrDirectory;
  }

  get domFileOrDirectoryEnumerator() {
    return this.chosen
      ? [this.chosen].values()
      : this.real.domFileOrDirectoryEnumerator;
  }

  get domFilesInWebKitDirectory() {
    return this.chosen ? [].values() : this.real.domFilesInWebKitDirectory;
  }

  open(callback) {
    const win = this.context?.window;
    const upload = armed.get(this.context?.currentWindowContext?.innerWindowId);
    if (
      !win ||
      !upload ||
      upload.taken ||
      this.mode === Ci.nsIFilePicker.modeGetFolder
    ) {
      this.real.open(callback);
      return;
    }
    upload.taken = true;
    this.chosen = new win.File([upload.bytes], upload.name, {
      type: fileType(upload.name),
      lastModified: Date.now(),
    });
    lazy.setTimeout(() => {
      callback.done(Ci.nsIFilePicker.returnOK);
      upload.answered = true;
    }, between(PICK_DELAY_MS));
  }

  close() {
    this.real.close();
  }
}

const answerChoosers = () => {
  if (answering) {
    return;
  }
  answering = true;
  const registrar = Components.manager.QueryInterface(Ci.nsIComponentRegistrar);
  const factory = {
    QueryInterface: ChromeUtils.generateQI(["nsIFactory"]),
    createInstance(iid) {
      const real = Cc[PROXY_CONTRACT].createInstance(Ci.nsIFilePicker);
      if (armed.size === 0) {
        return real.QueryInterface(iid);
      }
      return new AnsweringFilePicker(real).QueryInterface(iid);
    },
  };
  registrar.registerFactory(
    ANSWERING_CID,
    "live-web upload file picker",
    FILE_PICKER_CONTRACT,
    factory
  );
};

export class LiveWebUploadParent extends JSWindowActorParent {}

export class LiveWebUploadChild extends JSWindowActorChild {
  receiveMessage({ name, data }) {
    const windowId = this.manager.innerWindowId;
    if (name === "arm") {
      answerChoosers();
      armed.set(windowId, {
        name: data.name,
        bytes: data.bytes,
        taken: false,
        answered: false,
      });
      return true;
    }
    if (name === "answered") {
      const upload = armed.get(windowId);
      if (!upload) {
        return "unarmed";
      }
      if (upload.answered) {
        return "answered";
      }
      return upload.taken ? "taken" : "waiting";
    }
    if (name === "disarm") {
      armed.delete(windowId);
    }
    return null;
  }
}
