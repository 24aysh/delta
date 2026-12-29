//! All commands with their names, titles and default keybindings, plus the menu bar layout.

use egui::{Key, Modifiers};

use super::keymap::{Binding, Stroke, When};

const CTRL: Modifiers = Modifiers::CTRL;
const ALT: Modifiers = Modifiers::ALT;
const SHIFT: Modifiers = Modifiers::SHIFT;
const NONE: Modifiers = Modifiers::NONE;
const CTRL_SHIFT: Modifiers = Modifiers::CTRL.plus(Modifiers::SHIFT);
const CTRL_ALT: Modifiers = Modifiers::CTRL.plus(Modifiers::ALT);
const SHIFT_ALT: Modifiers = Modifiers::SHIFT.plus(Modifiers::ALT);
const CTRL_SHIFT_ALT: Modifiers = CTRL_SHIFT.plus(Modifiers::ALT);

const CTRL_K: Stroke = Stroke {
    mods: CTRL,
    key: Key::K,
};

macro_rules! commands {
    ($($cmd:ident $id:literal $title:literal $([$($binding:tt)*])*;)*) => {
        #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
        pub enum Cmd { $($cmd,)* }

        impl Cmd {
            pub const ALL: &'static [Self] = &[$(Self::$cmd,)*];

            /// Title as shown in the command palette.
            pub fn title(self) -> &'static str {
                match self { $(Self::$cmd => $title,)* }
            }

            /// Name in `keybindings.json`, which is VS Code's where it has such a command.
            pub fn id(self) -> &'static str {
                match self { $(Self::$cmd => $id,)* }
            }
        }

        /// The keys of VS Code on Linux, plus a few that people know from Windows.
        pub(super) static DEFAULTS: &[Binding] = &[$($(commands!(@binding $cmd $($binding)*),)*)*];
    };
    (@binding $cmd:ident K $mods:ident $key:ident $when:ident) => {
        Binding {
            command: Cmd::$cmd,
            prefix: Some(CTRL_K),
            stroke: Stroke { mods: $mods, key: Key::$key },
            when: When::$when,
        }
    };
    (@binding $cmd:ident $mods:ident $key:ident $when:ident) => {
        Binding {
            command: Cmd::$cmd,
            prefix: None,
            stroke: Stroke { mods: $mods, key: Key::$key },
            when: When::$when,
        }
    };
}

/// Keys that VS Code has only on Windows. They replace the default keys of these commands.
pub(super) static ON_WINDOWS: &[Binding] = &[
    key(Cmd::Format, SHIFT_ALT, Key::F, When::Editor),
    key(Cmd::BlockComment, SHIFT_ALT, Key::A, When::Editor),
    key(Cmd::CopyLineUp, SHIFT_ALT, Key::ArrowUp, When::Editor),
    key(Cmd::CopyLineDown, SHIFT_ALT, Key::ArrowDown, When::Editor),
    key(Cmd::CursorAbove, CTRL_ALT, Key::ArrowUp, When::Editor),
    key(Cmd::CursorBelow, CTRL_ALT, Key::ArrowDown, When::Editor),
    key(Cmd::GoBack, ALT, Key::ArrowLeft, When::Workbench),
    key(Cmd::GoForward, ALT, Key::ArrowRight, When::Workbench),
];

const fn key(command: Cmd, mods: Modifiers, key: Key, when: When) -> Binding {
    Binding {
        command,
        prefix: None,
        stroke: Stroke { mods, key },
        when,
    }
}

commands! {
    NewFile "workbench.action.files.newUntitledFile" "File: New Text File" [CTRL N Workbench];
    NewWindow "workbench.action.newWindow" "File: New Window" [CTRL_SHIFT N Always];
    OpenFile "workbench.action.files.openFile" "File: Open File..." [CTRL O Workbench];
    OpenFolder "workbench.action.files.openFolder" "File: Open Folder..." [K CTRL O Workbench];
    OpenRecent "workbench.action.openRecent" "File: Open Recent..." [CTRL R Workbench];
    Save "workbench.action.files.save" "File: Save" [CTRL S Workbench];
    SaveAs "workbench.action.files.saveAs" "File: Save As..." [CTRL_SHIFT S Workbench];
    SaveAll "workbench.action.files.saveAll" "File: Save All" [K NONE S Workbench];
    ToggleAutoSave "workbench.action.toggleAutoSave" "File: Toggle Auto Save";
    Revert "workbench.action.files.revert" "File: Revert File";
    CloseEditor "workbench.action.closeActiveEditor" "View: Close Editor" [CTRL W Workbench] [CTRL F4 Always];
    CloseOthers "workbench.action.closeOtherEditors" "View: Close Other Editors in Group";
    CloseSaved "workbench.action.closeUnmodifiedEditors" "View: Close Saved Editors in Group" [K NONE U Workbench];
    CloseGroup "workbench.action.closeEditorsInGroup" "View: Close All Editors in Group" [K NONE W Workbench];
    CloseAll "workbench.action.closeAllEditors" "View: Close All Editors" [K CTRL W Workbench];
    ReopenClosed "workbench.action.reopenClosedEditor" "View: Reopen Closed Editor" [CTRL_SHIFT T Always];
    KeepEditor "workbench.action.keepEditor" "View: Keep Editor" [K NONE Enter Workbench];
    CloseFolder "workbench.action.closeFolder" "Workspace: Close Folder" [K CTRL F Workbench] [K NONE F Workbench];
    CloseWindow "workbench.action.closeWindow" "File: Close Window" [CTRL_SHIFT W Always];
    Quit "workbench.action.quit" "File: Exit" [CTRL Q Workbench];

    Undo "undo" "Undo" [CTRL Z Editor];
    Redo "redo" "Redo" [CTRL Y Editor] [CTRL_SHIFT Z Editor];
    Cut "editor.action.clipboardCutAction" "Cut";
    Copy "editor.action.clipboardCopyAction" "Copy";
    Paste "editor.action.clipboardPasteAction" "Paste";
    Find "actions.find" "Find" [CTRL F Workbench];
    Replace "editor.action.startFindReplaceAction" "Replace" [CTRL H Workbench];
    FindNext "editor.action.nextMatchFindAction" "Find Next" [NONE F3 Workbench];
    FindPrevious "editor.action.previousMatchFindAction" "Find Previous" [SHIFT F3 Workbench];
    FindSelectionNext "editor.action.nextSelectionMatchFindAction" "Find Next Selection" [CTRL F3 Editor];
    FindSelectionPrevious "editor.action.previousSelectionMatchFindAction" "Find Previous Selection" [CTRL_SHIFT F3 Editor];
    SelectAllMatches "editor.action.selectAllMatches" "Select All Find Matches" [ALT Enter Workbench];
    FindInFiles "workbench.action.findInFiles" "Search: Find in Files" [CTRL_SHIFT F Always];
    ReplaceInFiles "workbench.action.replaceInFiles" "Search: Replace in Files" [CTRL_SHIFT H Always];
    NextSearchResult "search.action.focusNextSearchResult" "Search: Focus Next Search Result" [NONE F4 Workbench];
    PreviousSearchResult "search.action.focusPreviousSearchResult" "Search: Focus Previous Search Result" [SHIFT F4 Workbench];
    ToggleComment "editor.action.commentLine" "Toggle Line Comment" [CTRL Slash Editor];
    AddComment "editor.action.addCommentLine" "Add Line Comment" [K CTRL C Editor];
    RemoveComment "editor.action.removeCommentLine" "Remove Line Comment" [K CTRL U Editor];
    BlockComment "editor.action.blockComment" "Toggle Block Comment" [CTRL_SHIFT A Editor];
    TriggerSuggest "editor.action.triggerSuggest" "Trigger Suggest" [CTRL Space Editor] [CTRL I Editor];
    InsertSnippet "editor.action.insertSnippet" "Snippets: Insert Snippet";
    ConfigureSnippets "workbench.action.openSnippets" "Snippets: Configure Snippets";
    SignatureHelp "editor.action.triggerParameterHints" "Trigger Parameter Hints" [CTRL_SHIFT Space Editor];
    ShowHover "editor.action.showHover" "Show Hover" [K CTRL I Editor];
    RenameSymbol "editor.action.rename" "Rename Symbol" [NONE F2 Editor];
    QuickFix "editor.action.quickFix" "Quick Fix..." [CTRL Period Editor];
    Format "editor.action.formatDocument" "Format Document" [CTRL_SHIFT I Editor];
    FormatSelection "editor.action.formatSelection" "Format Selection";
    NextProblem "editor.action.marker.nextInFiles" "Go to Next Problem (Error, Warning)" [NONE F8 Workbench];
    PreviousProblem "editor.action.marker.prevInFiles" "Go to Previous Problem (Error, Warning)" [SHIFT F8 Workbench];
    ShowProblems "workbench.actions.view.problems" "View: Show Problems" [CTRL_SHIFT M Always];
    RestartServers "delta.restartLanguageServers" "Language Servers: Restart";

    SelectAll "editor.action.selectAll" "Select All" [CTRL A Editor];
    SelectLine "expandLineSelection" "Expand Line Selection" [CTRL L Editor];
    ExpandSelection "editor.action.smartSelect.expand" "Expand Selection" [SHIFT_ALT ArrowRight Editor];
    ShrinkSelection "editor.action.smartSelect.shrink" "Shrink Selection" [SHIFT_ALT ArrowLeft Editor];
    CopyLineUp "editor.action.copyLinesUpAction" "Copy Line Up" [CTRL_SHIFT_ALT ArrowUp Editor];
    CopyLineDown "editor.action.copyLinesDownAction" "Copy Line Down" [CTRL_SHIFT_ALT ArrowDown Editor];
    MoveLineUp "editor.action.moveLinesUpAction" "Move Line Up" [ALT ArrowUp Editor];
    MoveLineDown "editor.action.moveLinesDownAction" "Move Line Down" [ALT ArrowDown Editor];
    CursorAbove "editor.action.insertCursorAbove" "Add Cursor Above" [SHIFT_ALT ArrowUp Editor] [CTRL_SHIFT ArrowUp Editor];
    CursorBelow "editor.action.insertCursorBelow" "Add Cursor Below" [SHIFT_ALT ArrowDown Editor] [CTRL_SHIFT ArrowDown Editor];
    CursorsAtLineEnds "editor.action.insertCursorAtEndOfEachLineSelected" "Add Cursors to Line Ends" [SHIFT_ALT I Editor];
    CursorUndo "cursorUndo" "Cursor Undo" [CTRL U Editor];
    NextOccurrence "editor.action.addSelectionToNextFindMatch" "Add Selection To Next Find Match" [CTRL D Editor];
    SkipOccurrence "editor.action.moveSelectionToNextFindMatch" "Move Last Selection To Next Find Match" [K CTRL D Editor];
    AllOccurrences "editor.action.selectHighlights" "Select All Occurrences of Find Match" [CTRL_SHIFT L Editor] [CTRL F2 Editor];
    DeleteLine "editor.action.deleteLines" "Delete Line" [CTRL_SHIFT K Editor];
    LineBelow "editor.action.insertLineAfter" "Insert Line Below" [CTRL Enter Editor];
    LineAbove "editor.action.insertLineBefore" "Insert Line Above" [CTRL_SHIFT Enter Editor];
    IndentLines "editor.action.indentLines" "Indent Line" [CTRL CloseBracket Editor];
    OutdentLines "editor.action.outdentLines" "Outdent Line" [CTRL OpenBracket Editor];
    Uppercase "editor.action.transformToUppercase" "Transform to Uppercase";
    Lowercase "editor.action.transformToLowercase" "Transform to Lowercase";
    TrimWhitespace "editor.action.trimTrailingWhitespace" "Trim Trailing Whitespace" [K CTRL X Editor];
    ScrollLineUp "scrollLineUp" "Scroll Line Up" [CTRL ArrowUp Editor];
    ScrollLineDown "scrollLineDown" "Scroll Line Down" [CTRL ArrowDown Editor];
    ScrollPageUp "scrollPageUp" "Scroll Page Up" [ALT PageUp Editor];
    ScrollPageDown "scrollPageDown" "Scroll Page Down" [ALT PageDown Editor];

    CommandPalette "workbench.action.showCommands" "Show All Commands" [CTRL_SHIFT P Always] [NONE F1 Always];
    ShowExplorer "workbench.view.explorer" "View: Show Explorer" [CTRL_SHIFT E Always];
    ShowSearch "workbench.view.search" "View: Show Search";
    ShowScm "workbench.view.scm" "View: Show Source Control" [CTRL_SHIFT G Always];
    ShowExtensions "workbench.view.extensions" "View: Show Extensions" [CTRL_SHIFT X Always];
    CheckExtensionUpdates "workbench.extensions.action.checkForUpdates" "Extensions: Check for Extension Updates";
    UpdateExtensions "workbench.extensions.action.updateAllExtensions" "Extensions: Update All Extensions";
    ToggleSidebar "workbench.action.toggleSidebarVisibility" "View: Toggle Primary Side Bar Visibility" [CTRL B Always];
    TogglePanel "workbench.action.togglePanel" "View: Toggle Panel Visibility" [CTRL J Always];
    MaximizePanel "workbench.action.toggleMaximizedPanel" "View: Toggle Maximized Panel";
    ShowOutput "workbench.action.output.toggleOutput" "View: Show Output" [K CTRL H Always] [CTRL_SHIFT U Always];
    SplitEditor "workbench.action.splitEditor" "View: Split Editor Right" [CTRL Backslash Always];
    FocusFirstGroup "workbench.action.focusFirstEditorGroup" "View: Focus First Editor Group" [CTRL Num1 Always];
    FocusSecondGroup "workbench.action.focusSecondEditorGroup" "View: Focus Second Editor Group" [CTRL Num2 Always];
    FocusThirdGroup "workbench.action.focusThirdEditorGroup" "View: Focus Third Editor Group" [CTRL Num3 Always];
    FocusLeftGroup "workbench.action.focusLeftGroup" "View: Focus Left Editor Group" [K CTRL ArrowLeft Always];
    FocusRightGroup "workbench.action.focusRightGroup" "View: Focus Right Editor Group" [K CTRL ArrowRight Always];
    MoveGroupLeft "workbench.action.moveActiveEditorGroupLeft" "View: Move Editor Group Left" [K NONE ArrowLeft Workbench];
    MoveGroupRight "workbench.action.moveActiveEditorGroupRight" "View: Move Editor Group Right" [K NONE ArrowRight Workbench];
    MoveEditorLeft "workbench.action.moveEditorLeftInGroup" "View: Move Editor Left" [CTRL_SHIFT PageUp Always];
    MoveEditorRight "workbench.action.moveEditorRightInGroup" "View: Move Editor Right" [CTRL_SHIFT PageDown Always];
    EditorToPreviousGroup "workbench.action.moveEditorToPreviousGroup" "View: Move Editor into Previous Group" [CTRL_ALT ArrowLeft Always];
    EditorToNextGroup "workbench.action.moveEditorToNextGroup" "View: Move Editor into Next Group" [CTRL_ALT ArrowRight Always];
    NextEditor "workbench.action.nextEditor" "View: Open Next Editor" [CTRL PageDown Always];
    PreviousEditor "workbench.action.previousEditor" "View: Open Previous Editor" [CTRL PageUp Always];
    RecentEditor "workbench.action.quickOpenPreviousRecentlyUsedEditorInGroup" "View: Open Previous Recently Used Editor in Group" [CTRL Tab Always];
    OldestEditor "workbench.action.quickOpenLeastRecentlyUsedEditorInGroup" "View: Open Least Recently Used Editor in Group" [CTRL_SHIFT Tab Always];
    AllEditors "workbench.action.showAllEditors" "View: Show All Editors" [K CTRL P Always];
    OpenPreview "markdown.showPreview" "Markdown: Open Preview" [CTRL_SHIFT V Markdown];
    OpenPreviewAside "markdown.showPreviewToSide" "Markdown: Open Preview to the Side" [K NONE V Markdown];
    ShowSource "markdown.showSource" "Markdown: Show Source";
    ToggleWordWrap "editor.action.toggleWordWrap" "View: Toggle Word Wrap" [ALT Z Workbench];
    ToggleMinimap "editor.action.toggleMinimap" "View: Toggle Minimap";
    ZoomIn "workbench.action.zoomIn" "View: Zoom In" [CTRL Equals Always] [CTRL Plus Always] [CTRL_SHIFT Equals Always];
    ZoomOut "workbench.action.zoomOut" "View: Zoom Out" [CTRL Minus Always];
    ZoomReset "workbench.action.zoomReset" "View: Reset Zoom" [CTRL Num0 Always];
    FullScreen "workbench.action.toggleFullScreen" "View: Toggle Full Screen" [NONE F11 Always];
    ZenMode "workbench.action.toggleZenMode" "View: Toggle Zen Mode" [K NONE Z Workbench];
    Welcome "workbench.action.openWalkthrough" "Help: Welcome";
    About "workbench.action.showAboutDialog" "Help: About";

    QuickOpen "workbench.action.quickOpen" "Go to File..." [CTRL P Always] [CTRL E Workbench];
    GotoLine "workbench.action.gotoLine" "Go to Line/Column..." [CTRL G Workbench];
    GotoBracket "editor.action.jumpToBracket" "Go to Bracket" [CTRL_SHIFT Backslash Editor];
    GotoDefinition "editor.action.revealDefinition" "Go to Definition" [NONE F12 Editor];
    DefinitionAside "editor.action.revealDefinitionAside" "Open Definition to the Side" [K NONE F12 Editor];
    GotoTypeDefinition "editor.action.goToTypeDefinition" "Go to Type Definition";
    GotoImplementation "editor.action.goToImplementation" "Go to Implementations" [CTRL F12 Editor];
    GotoReferences "editor.action.goToReferences" "Go to References" [SHIFT F12 Editor];
    GotoSymbol "workbench.action.gotoSymbol" "Go to Symbol in Editor..." [CTRL_SHIFT O Workbench];
    WorkspaceSymbols "workbench.action.showAllSymbols" "Go to Symbol in Workspace..." [CTRL T Workbench];
    GoBack "workbench.action.navigateBack" "Go Back" [CTRL_ALT Minus Always] [ALT ArrowLeft Workbench];
    GoForward "workbench.action.navigateForward" "Go Forward" [CTRL_SHIFT Minus Always] [ALT ArrowRight Workbench];

    ToggleTerminal "workbench.action.terminal.toggleTerminal" "View: Toggle Terminal" [CTRL Backtick Always];
    NewTerminal "workbench.action.terminal.new" "Terminal: Create New Terminal" [CTRL_SHIFT Backtick Always];
    NewTerminalWithProfile "workbench.action.terminal.newWithProfile" "Terminal: Create New Terminal (With Profile)";
    SplitTerminal "workbench.action.terminal.split" "Terminal: Split Terminal" [CTRL_SHIFT Num5 Always];
    KillTerminal "workbench.action.terminal.kill" "Terminal: Kill the Active Terminal Instance";
    ClearTerminal "workbench.action.terminal.clear" "Terminal: Clear";
    NextTerminal "workbench.action.terminal.focusNext" "Terminal: Focus Next Terminal" [CTRL PageDown Terminal] [ALT ArrowRight Terminal];
    PreviousTerminal "workbench.action.terminal.focusPrevious" "Terminal: Focus Previous Terminal" [CTRL PageUp Terminal] [ALT ArrowLeft Terminal];
    RunSelection "workbench.action.terminal.runSelectedText" "Terminal: Run Selected Text In Active Terminal";

    RunCode "code-runner.run" "Run Code" [CTRL_ALT N Always] [NONE F5 Workbench] [CTRL F5 Workbench];
    StopCode "code-runner.stop" "Stop Code Run" [CTRL_ALT M Always] [SHIFT F5 Always];
    ConfigureRunner "delta.configureRunner" "Code Runner: Configure Run Command for This Language";
    SelectInterpreter "python.setInterpreter" "Python: Select Interpreter";
    ClearInterpreter "python.clearWorkspaceInterpreter" "Python: Clear Workspace Interpreter Setting";

    OpenSettings "workbench.action.openSettings" "Preferences: Open Settings (JSON)" [CTRL Comma Always];
    Shortcuts "workbench.action.openGlobalKeybindings" "Preferences: Open Keyboard Shortcuts" [K CTRL S Always];
    ShortcutsFile "workbench.action.openGlobalKeybindingsFile" "Preferences: Open Keyboard Shortcuts (JSON)";
    DefaultShortcuts "workbench.action.openDefaultKeybindingsFile" "Preferences: Open Default Keyboard Shortcuts (JSON)";
    ColorTheme "workbench.action.selectTheme" "Preferences: Color Theme" [K CTRL T Workbench];
    FileIconTheme "workbench.action.selectIconTheme" "Preferences: File Icon Theme";
    ToggleTheme "workbench.action.toggleLightDarkThemes" "Preferences: Toggle between Light/Dark Themes";
    EditorFont "delta.selectEditorFont" "Preferences: Change Editor Font";
    EditorFontSize "delta.selectEditorFontSize" "Preferences: Change Editor Font Size";
    TerminalFont "delta.selectTerminalFont" "Preferences: Change Terminal Font";
    TerminalFontSize "delta.selectTerminalFontSize" "Preferences: Change Terminal Font Size";
    ToggleLigatures "delta.toggleFontLigatures" "Preferences: Toggle Editor Font Ligatures";
    SelectShell "workbench.action.terminal.selectDefaultShell" "Terminal: Select Default Shell";

    ChangeLanguage "workbench.action.editor.changeLanguageMode" "Change Language Mode" [K NONE M Workbench];
    ChangeEol "workbench.action.editor.changeEOL" "Change End of Line Sequence";
    ChangeIndent "changeEditorIndentation" "Change Indentation";

    NewExplorerFile "explorer.newFile" "File: New File...";
    NewExplorerFolder "explorer.newFolder" "File: New Folder...";
    RefreshExplorer "workbench.files.action.refreshFilesExplorer" "File: Refresh Explorer";
    CollapseExplorer "workbench.files.action.collapseExplorerFolders" "File: Collapse Folders in Explorer";
    CopyPath "copyFilePath" "File: Copy Path of Active File" [K NONE P Workbench] [CTRL_ALT C Workbench];
    CopyRelativePath "copyRelativeFilePath" "File: Copy Relative Path of Active File" [CTRL_SHIFT_ALT C Workbench];
    RevealFile "workbench.files.action.showActiveFileInExplorer" "File: Reveal Active File in Explorer View";
    RevealInManager "revealFileInOS" "File: Open Containing Folder" [K NONE R Workbench];
    OpenInNewWindow "workbench.action.files.showOpenedFileInNewWindow" "File: Open Active File in New Window" [K NONE O Workbench];

    GitRefresh "git.refresh" "Git: Refresh";
    GitCommit "git.commit" "Git: Commit";
    GitStageAll "git.stageAll" "Git: Stage All Changes";
    GitUnstageAll "git.unstageAll" "Git: Unstage All Changes";
    GitCheckout "git.checkout" "Git: Checkout to...";
    GitPull "git.pull" "Git: Pull";
    GitPush "git.push" "Git: Push";
}

impl Cmd {
    pub fn by_id(id: &str) -> Option<Self> {
        // VS Code has two names for a few things.
        let id = match id {
            "saveAll" => "workbench.action.files.saveAll",
            "editor.action.changeAll" => "editor.action.selectHighlights",
            "workbench.action.openSettingsJson" => "workbench.action.openSettings",
            "workbench.action.files.copyPathOfActiveFile" => "copyFilePath",
            "workbench.action.files.revealActiveFileInWindows" => "revealFileInOS",
            id => id,
        };
        Self::ALL.iter().copied().find(|c| c.id() == id)
    }
}

/// An entry of the menu bar: a command with a shorter label, or a separator.
pub type MenuEntry = Option<(Cmd, &'static str)>;

pub static MENU_BAR: &[(&str, &[MenuEntry])] = &[
    (
        "File",
        &[
            Some((Cmd::NewFile, "New Text File")),
            Some((Cmd::NewWindow, "New Window")),
            None,
            Some((Cmd::OpenFile, "Open File...")),
            Some((Cmd::OpenFolder, "Open Folder...")),
            Some((Cmd::OpenRecent, "Open Recent...")),
            None,
            Some((Cmd::Save, "Save")),
            Some((Cmd::SaveAs, "Save As...")),
            Some((Cmd::SaveAll, "Save All")),
            None,
            Some((Cmd::ToggleAutoSave, "Auto Save")),
            Some((Cmd::OpenSettings, "Settings")),
            Some((Cmd::Shortcuts, "Keyboard Shortcuts")),
            Some((Cmd::ShowExtensions, "Extensions")),
            Some((Cmd::ColorTheme, "Color Theme...")),
            Some((Cmd::ConfigureSnippets, "Configure Snippets...")),
            Some((Cmd::FileIconTheme, "File Icon Theme...")),
            Some((Cmd::EditorFont, "Editor Font...")),
            Some((Cmd::TerminalFont, "Terminal Font...")),
            None,
            Some((Cmd::Revert, "Revert File")),
            Some((Cmd::CloseEditor, "Close Editor")),
            Some((Cmd::CloseFolder, "Close Folder")),
            None,
            Some((Cmd::Quit, "Exit")),
        ],
    ),
    (
        "Edit",
        &[
            Some((Cmd::Undo, "Undo")),
            Some((Cmd::Redo, "Redo")),
            None,
            Some((Cmd::Cut, "Cut")),
            Some((Cmd::Copy, "Copy")),
            Some((Cmd::Paste, "Paste")),
            None,
            Some((Cmd::Find, "Find")),
            Some((Cmd::Replace, "Replace")),
            None,
            Some((Cmd::FindInFiles, "Find in Files")),
            Some((Cmd::ReplaceInFiles, "Replace in Files")),
            None,
            Some((Cmd::ToggleComment, "Toggle Line Comment")),
            Some((Cmd::BlockComment, "Toggle Block Comment")),
        ],
    ),
    (
        "Selection",
        &[
            Some((Cmd::SelectAll, "Select All")),
            Some((Cmd::ExpandSelection, "Expand Selection")),
            Some((Cmd::ShrinkSelection, "Shrink Selection")),
            None,
            Some((Cmd::CopyLineUp, "Copy Line Up")),
            Some((Cmd::CopyLineDown, "Copy Line Down")),
            Some((Cmd::MoveLineUp, "Move Line Up")),
            Some((Cmd::MoveLineDown, "Move Line Down")),
            None,
            Some((Cmd::CursorAbove, "Add Cursor Above")),
            Some((Cmd::CursorBelow, "Add Cursor Below")),
            Some((Cmd::CursorsAtLineEnds, "Add Cursors to Line Ends")),
            Some((Cmd::NextOccurrence, "Add Next Occurrence")),
            Some((Cmd::AllOccurrences, "Select All Occurrences")),
        ],
    ),
    (
        "View",
        &[
            Some((Cmd::CommandPalette, "Command Palette...")),
            None,
            Some((Cmd::ShowExplorer, "Explorer")),
            Some((Cmd::FindInFiles, "Search")),
            Some((Cmd::ShowScm, "Source Control")),
            Some((Cmd::ShowExtensions, "Extensions")),
            None,
            Some((Cmd::ShowProblems, "Problems")),
            Some((Cmd::ShowOutput, "Output")),
            Some((Cmd::ToggleTerminal, "Terminal")),
            None,
            Some((Cmd::ToggleSidebar, "Primary Side Bar")),
            Some((Cmd::TogglePanel, "Panel")),
            Some((Cmd::ToggleWordWrap, "Word Wrap")),
            Some((Cmd::ToggleMinimap, "Minimap")),
            Some((Cmd::SplitEditor, "Split Editor Right")),
            None,
            Some((Cmd::ZoomIn, "Zoom In")),
            Some((Cmd::ZoomOut, "Zoom Out")),
            Some((Cmd::ZoomReset, "Reset Zoom")),
            Some((Cmd::FullScreen, "Full Screen")),
            Some((Cmd::ZenMode, "Zen Mode")),
        ],
    ),
    (
        "Go",
        &[
            Some((Cmd::GoBack, "Back")),
            Some((Cmd::GoForward, "Forward")),
            None,
            Some((Cmd::NextEditor, "Next Editor")),
            Some((Cmd::PreviousEditor, "Previous Editor")),
            None,
            Some((Cmd::QuickOpen, "Go to File...")),
            Some((Cmd::WorkspaceSymbols, "Go to Symbol in Workspace...")),
            None,
            Some((Cmd::GotoSymbol, "Go to Symbol in Editor...")),
            Some((Cmd::GotoDefinition, "Go to Definition")),
            Some((Cmd::GotoTypeDefinition, "Go to Type Definition")),
            Some((Cmd::GotoImplementation, "Go to Implementations")),
            Some((Cmd::GotoReferences, "Go to References")),
            None,
            Some((Cmd::GotoLine, "Go to Line/Column...")),
            Some((Cmd::GotoBracket, "Go to Bracket")),
            None,
            Some((Cmd::NextProblem, "Next Problem")),
            Some((Cmd::PreviousProblem, "Previous Problem")),
        ],
    ),
    (
        "Run",
        &[
            Some((Cmd::RunCode, "Run Code")),
            Some((Cmd::StopCode, "Stop")),
            None,
            Some((Cmd::RunSelection, "Run Selected Text in Terminal")),
            None,
            Some((Cmd::ConfigureRunner, "Configure Run Command...")),
        ],
    ),
    (
        "Terminal",
        &[
            Some((Cmd::NewTerminal, "New Terminal")),
            Some((Cmd::SplitTerminal, "Split Terminal")),
            None,
            Some((Cmd::RunSelection, "Run Selected Text")),
            Some((Cmd::ClearTerminal, "Clear")),
            Some((Cmd::KillTerminal, "Kill Terminal")),
            None,
            Some((Cmd::SelectShell, "Select Default Shell...")),
        ],
    ),
    (
        "Help",
        &[
            Some((Cmd::Welcome, "Welcome")),
            Some((Cmd::CommandPalette, "Show All Commands")),
            None,
            Some((Cmd::About, "About")),
        ],
    ),
];
