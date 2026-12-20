//! The menu's Windows Terminal tab. The menu titles its tab TITLE, so a second `update` can find
//! that tab and switch to it rather than open another menu. Windows Terminal's command line
//! focuses a tab only by its position, so the switch goes through UI Automation, which finds
//! the tab by its title.

pub const TITLE: &str = "update";

/// Sets the console tab's title.
pub fn set_title() {
    crate::term::raw(&format!("\x1b]0;{TITLE}\x07"));
}

/// Selects the tab, and brings its window forward, when it exists. Windows PowerShell 5.1 has the
/// UI Automation assemblies, so it does the work (about half a second).
const FOCUS: &str = "Add-Type -AssemblyName UIAutomationClient, UIAutomationTypes
$A = [System.Windows.Automation.AutomationElement]
$C = [System.Windows.Automation.PropertyCondition]
$S = [System.Windows.Automation.TreeScope]
$wins = $A::RootElement.FindAll($S::Children, $C::new($A::ClassNameProperty, 'CASCADIA_HOSTING_WINDOW_CLASS'))
foreach ($w in $wins) {
  $tab = $w.FindFirst($S::Descendants, [System.Windows.Automation.AndCondition]::new(
    $C::new($A::ControlTypeProperty, [System.Windows.Automation.ControlType]::TabItem),
    $C::new($A::NameProperty, 'TITLE')))
  if ($tab) {
    $tab.GetCurrentPattern([System.Windows.Automation.SelectionItemPattern]::Pattern).Select()
    $w.SetFocus()
    'found'
    exit 0
  }
}
exit 1";

/// Whether another menu runs and its tab was brought forward.
pub fn focus_open_menu() -> bool {
    let me = std::process::id();
    let others = crate::sys::processes_named(&["update".to_string()]).into_iter().any(|p| p.pid != me);
    if !others {
        return false;
    }
    let mut c = std::process::Command::new(crate::sys::windows_powershell());
    c.args(["-NoProfile", "-NonInteractive", "-Command", &FOCUS.replace("TITLE", TITLE)]);
    matches!(crate::providers::lookup(|| crate::tool::capture(c)), Ok((0, out)) if out.iter().any(|l| l.trim() == "found"))
}
