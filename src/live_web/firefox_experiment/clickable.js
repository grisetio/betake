"use strict";

var liveWebClickable =
  typeof liveWebClickable === "object"
    ? liveWebClickable
    : {
        controls:
          "a[href], button, input, select, textarea, summary, " +
          "[role=button], [role=link], [role=checkbox], [role=radio], [role=tab], " +
          "[role=menuitem], [role=option], [role=switch]",
        handles: element =>
          element.hasAttribute("onclick") ||
          (element.hasAttribute("tabindex") && element.tabIndex >= 0),
      };
