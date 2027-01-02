//! Who may send which request over a connection. There is no arm for "the rest": a new request
//! does not compile until it has a line here.

use bunshn_protocol::Request;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Right {
    /// Every client: this computer's own, and a paired device.
    Any,
    /// Decides which commands of a repository may run: only for a client on this computer, or one
    /// that came in over SSH, which could run anything here anyway. A paired device, be it a
    /// phone or another computer, may not.
    Trust,
    /// Every client's address, and who may connect: only for this computer's own.
    Devices,
    /// Every client, but "always allow" for a skill, a project's settings or its language servers
    /// is `Trust`'s (`Core::trusts_a_skill`).
    Answer,
}

pub(crate) fn of(req: &Request) -> Right {
    match req {
        Request::TrustActions { .. }
        | Request::ForgetActionsTrust { .. }
        | Request::AllowLanguageServers { .. } => Right::Trust,
        Request::ListClients | Request::RemoveDevice { .. } => Right::Devices,
        Request::AnswerApproval { .. } => Right::Answer,
        Request::ListProjects
        | Request::AddProject { .. }
        | Request::CreateThread { .. }
        | Request::SendPrompt { .. }
        | Request::GetMessages { .. }
        | Request::Interrupt { .. }
        | Request::SetThreadOptions { .. }
        | Request::GetTimeline { .. }
        | Request::SetThreadProvider { .. }
        | Request::RenameThread { .. }
        | Request::GetTurns { .. }
        | Request::GetDiff { .. }
        | Request::RevertFile { .. }
        | Request::RewindToTurn { .. }
        | Request::CreateWorktree { .. }
        | Request::GetGitStatus { .. }
        | Request::ListBranches { .. }
        | Request::Commit { .. }
        | Request::Push { .. }
        | Request::CreatePullRequest { .. }
        | Request::RemoveWorktree { .. }
        | Request::GenerateCommitMessage { .. }
        | Request::ListAgents { .. }
        | Request::SetThreadAgent { .. }
        | Request::ListModels { .. }
        | Request::OpenTerminal { .. }
        | Request::TerminalInput { .. }
        | Request::ResizeTerminal { .. }
        | Request::CloseTerminal { .. }
        | Request::ListHarnesses
        | Request::SpawnThread { .. }
        | Request::ForkThread { .. }
        | Request::ListDir { .. }
        | Request::ReadFile { .. }
        | Request::SetAgentAccess { .. }
        | Request::SetAutoContinue { .. }
        | Request::Mcp { .. }
        | Request::SaveAutomation(..)
        | Request::DeleteAutomation { .. }
        | Request::RunAutomation { .. }
        | Request::GetAutomationLogs
        | Request::SetAutomationOptions { .. }
        | Request::DraftAutomation { .. }
        // Where the tools of a client's own window are.
        | Request::TellLayout { .. }
        | Request::LastLayout
        | Request::LayoutDone { .. }
        | Request::PolishText { .. }
        | Request::BrowseFolders { .. }
        | Request::ArchiveThread { .. }
        | Request::Orchestrator
        | Request::SettleThread { .. }
        | Request::SetAutoArchive { .. }
        | Request::LspDiagnostics { .. }
        | Request::LspHover { .. }
        | Request::CodeOutline { .. }
        | Request::CodeSearch { .. }
        | Request::CodeMap { .. }
        | Request::SetThreadEffort { .. }
        | Request::HarnessDefault { .. }
        | Request::ListCommands { .. }
        | Request::Overview { .. }
        | Request::GetTimelinePage { .. }
        | Request::DeleteThread { .. }
        | Request::RemoveProject { .. }
        | Request::QueuePrompt { .. }
        | Request::CancelQueuedPrompt { .. }
        | Request::AnswerQuestion { .. }
        | Request::Transcribe { .. }
        | Request::Speak { .. }
        | Request::PairToken
        | Request::ReadImage { .. }
        | Request::PinThread { .. }
        | Request::SetProjectSingleThread { .. }
        | Request::GetGitSettings
        | Request::SetGitSettings { .. }
        | Request::ListForges
        | Request::ForgeSignIn { .. }
        | Request::ForgeSignInPoll { .. }
        | Request::ForgeSetToken { .. }
        | Request::ForgeSignOut { .. }
        | Request::SetUnsent(..)
        | Request::StartThread(..)
        | Request::GetScratch { .. }
        | Request::SetScratch { .. }
        | Request::DeleteScratch { .. }
        | Request::GetRuns { .. }
        | Request::Run { .. }
        | Request::ClearContext { .. }
        | Request::RestartAgent { .. }
        | Request::ListToolServers { .. }
        | Request::ListSharedTools
        | Request::CheckSharedTool(..)
        | Request::KeySharedTool { .. }
        | Request::SignInSharedTool { .. }
        | Request::SignedInSharedTool { .. }
        | Request::AddSharedTool { .. }
        | Request::SetSharedTool { .. }
        | Request::RemoveSharedTool { .. }
        | Request::FindSharedTools
        | Request::AllowWithKeys { .. }
        | Request::SetProjectFolders { .. }
        | Request::RenameProject { .. }
        | Request::SetProjectSteering { .. }
        | Request::Upload { .. }
        | Request::StartWithFiles { .. }
        | Request::SendWithFiles { .. }
        | Request::MergeIntoParent { .. }
        | Request::RevertHunk { .. }
        | Request::CommitHunks { .. }
        | Request::Search { .. }
        | Request::FindInThread { .. }
        | Request::FindFiles { .. }
        | Request::ReadAttached { .. }
        | Request::SteerPrompt { .. }
        | Request::EditQueuedPrompt { .. }
        | Request::MoveQueuedPrompt { .. }
        | Request::SendQueuedNow { .. }
        | Request::PreviewHandoff { .. }
        | Request::SetHandoff { .. }
        | Request::GetHandoff { .. }
        | Request::Follow { .. }
        | Request::WatchTerminal { .. }
        | Request::MarkRead { .. }
        | Request::PlanLimits { .. }
        | Request::ResumeAtReset { .. }
        | Request::CancelResume { .. }
        | Request::GoOn { .. }
        | Request::SetAutoResume { .. }
        | Request::ListBranchesDetailed { .. }
        | Request::Fetch { .. }
        | Request::SwitchBranch { .. }
        | Request::Pull { .. }
        | Request::UpdateFromBase { .. }
        | Request::RestoreStash { .. }
        | Request::StashToBranch { .. }
        | Request::DropStash { .. }
        | Request::DeleteThreadStashed { .. }
        | Request::RemoveProjectStashed { .. }
        | Request::GetPullRequest { .. }
        | Request::GetCheckLog { .. }
        | Request::PrepareCheckFix { .. }
        | Request::MergePullRequest { .. }
        | Request::SetAutoMerge { .. }
        | Request::MarkPullRequestReady { .. }
        | Request::NewProject { .. }
        | Request::SetProjectActions { .. }
        | Request::SuggestActions { .. }
        | Request::RunAction { .. }
        | Request::PrepareRunFix { .. }
        | Request::SetProjectSetup { .. }
        | Request::SkipSetup { .. }
        | Request::RetrySetup { .. }
        | Request::GetSharedActions { .. }
        | Request::WriteFile { .. }
        | Request::LimitHistory { .. }
        | Request::SetGoal { .. }
        | Request::PauseGoal { .. }
        | Request::ResumeGoal { .. }
        | Request::ClearGoal { .. }
        | Request::SetGoalDefaults(..)
        | Request::SetPromptSuggestions { .. }
        | Request::GetPromptSuggestions { .. }
        | Request::GetVoice { .. }
        | Request::DownloadVoice { .. }
        | Request::CancelVoiceDownload
        | Request::RemoveVoice
        | Request::GetTimelineAround { .. }
        | Request::ListNotes(..)
        | Request::SaveNote { .. }
        | Request::DeleteNote { .. }
        | Request::RestoreNote { .. }
        | Request::KeepNote { .. }
        | Request::PinNote { .. }
        | Request::SetMemory { .. }
        | Request::ListThreadNotes { .. }
        | Request::StartMerge { .. }
        | Request::SolveStash { .. }
        | Request::PrepareMergeFix { .. }
        | Request::GetConflict { .. }
        | Request::ResolveConflict { .. }
        | Request::FinishMerge { .. }
        | Request::AbortMerge { .. }
        | Request::SetUpdateMethod { .. }
        | Request::BringIn { .. }
        | Request::UndoRebase { .. }
        | Request::ForcePush { .. }
        | Request::TakeRemote { .. }
        | Request::PreviewMove { .. }
        | Request::MoveThread { .. }
        | Request::GetAgentLimits
        | Request::SetAgentLimits { .. }
        | Request::SetCodeMode { .. }
        | Request::SetComputerLook(..)
        | Request::ListSkills { .. }
        | Request::HarnessModels { .. }
        | Request::SetProjectRuns { .. }
        | Request::SetChildEffort(..)
        | Request::GoOnWith { .. }
        | Request::SetThreadExtra { .. }
        | Request::NotTyped { .. }
        | Request::GetHelpers { .. }
        | Request::GetHelper { .. }
        | Request::RunScript { .. }
        | Request::ProjectFacts { .. }
        | Request::GetTurnTimes { .. }
        | Request::GetFigures { .. }
        | Request::GetEvents { .. }
        | Request::GetEventDetail { .. }
        | Request::GetAddresses { .. }
        | Request::GetWidgets { .. }
        | Request::SetWidget { .. }
        // What the press does is asked about by itself, with its own right (`Core::press`).
        | Request::PressWidget { .. }
        // A yes to what is asked, as `AnswerApproval`: never one to a skill or a project's settings.
        | Request::AllowFor { .. }
        | Request::ListAllowed
        | Request::TakeBackAllowed { .. }
        | Request::SendMessage(_)
        // What is shown as one entry: it gives no computer a right over another.
        | Request::SetProjectLink { .. } => Right::Any,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// One of every request, from the protocol's golden file.
    #[test]
    fn the_table_holds_the_rules_that_were() {
        let golden = include_str!("../../bunshn-protocol/tests/golden.txt");
        let mut seen = std::collections::HashSet::new();
        for line in golden.lines().filter(|l| l.starts_with("Request::")) {
            let (name, hex) = line.split_once(' ').unwrap();
            let name = name["Request::".len()..].split('>').next().unwrap();
            let bytes: Vec<u8> = (0..hex.len())
                .step_by(2)
                .map(|i| u8::from_str_radix(&hex[i..i + 2], 16).unwrap())
                .collect();
            let req: Request = postcard::from_bytes(&bytes).unwrap();
            let want = match name {
                "TrustActions" | "ForgetActionsTrust" | "AllowLanguageServers" => Right::Trust,
                "ListClients" | "RemoveDevice" => Right::Devices,
                "AnswerApproval" => Right::Answer,
                _ => Right::Any,
            };
            assert_eq!(of(&req), want, "{name}");
            seen.insert(name);
        }
        assert!(seen.len() >= 201, "{}", seen.len());
    }
}
