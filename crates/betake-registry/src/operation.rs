use crate::command::Command;
use crate::named::named;
use crate::table::COMMANDS;

named! {
    pub enum Operation {
        WebSearch = "web.search",
        WebFetch = "web.fetch",
        PageOpen = "page.open",
        PageBack = "page.back",
        PageForward = "page.forward",
        PageReload = "page.reload",
        PageRead = "page.read",
        PageSnapshot = "page.snapshot",
        PageLook = "page.look",
        PageMatch = "page.match",
        PageMeasure = "page.measure",
        PageOrient = "page.orient",
        PageSave = "page.save",
        PageData = "page.data",
        PageFindRole = "page.find_role",
        PageFindLabel = "page.find_label",
        PageFindText = "page.find_text",
        PageClick = "page.click",
        PageHover = "page.hover",
        PageCheck = "page.check",
        PageUncheck = "page.uncheck",
        PageFill = "page.fill",
        PageFillSecret = "page.fill_secret",
        PageType = "page.type",
        PagePress = "page.press",
        PageDrag = "page.drag",
        PageSelect = "page.select",
        PageScroll = "page.scroll",
        PageUpload = "page.upload",
        DialogAccept = "dialog.accept",
        DialogDismiss = "dialog.dismiss",
        PageWaitRef = "page.wait_ref",
        PageWaitUrl = "page.wait_url",
        PageWaitText = "page.wait_text",
        PageWaitDownload = "page.wait_download",
        PageGetUrl = "page.get_url",
        PageGetTitle = "page.get_title",
        PageGetText = "page.get_text",
        PageGetValue = "page.get_value",
        PageGetAttribute = "page.get_attribute",
        TabList = "tab.list",
        TabNew = "tab.new",
        TabSelect = "tab.select",
        TabClose = "tab.close",
        TabHandoff = "tab.handoff",
        TabTakeBack = "tab.take_back",
        LabOpen = "lab.open",
        LogsList = "logs.list",
        LogsExport = "logs.export",
        RequestStatus = "request.status",
        DetectionReport = "detection.report",
        UsageReport = "usage.report",
        MachineSetup = "machine.setup",
        ViewSetup = "view.setup",
        ViewStatus = "view.status",
        SecurityStatus = "security.status",
        DiagnosticsCaptureStart = "diagnostics.capture.start",
        DiagnosticsCaptureStatus = "diagnostics.capture.status",
        DiagnosticsCaptureStop = "diagnostics.capture.stop",
        DiagnosticsCapturePurge = "diagnostics.capture.purge",
    }
}

impl Operation {
    pub fn command(self) -> &'static Command {
        &COMMANDS[self as usize]
    }
}
