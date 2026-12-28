//! The computer's own names and descriptions of its modules, in the app's
//! language. A computer sends them in English only; a text it wrote itself
//! that is not listed here (a newer module, a user's janitor) shows as sent.

use clarp_core::tr;

pub fn known(text: &str) -> String {
    match text {
        // i18n: Modules, title of a place a module shows (noun): one call with an agent
        "Call" => tr!("Call"),
        // i18n: Modules, what the call button in a chat does
        "Start or answer an agent call from a chat." => {
            tr!("Start or answer an agent call from a chat.")
        }
        // i18n: Modules, title of a place a module shows (noun): who is in a call
        "Participants" => tr!("Participants"),
        // i18n: Modules, what the list of people and agents in a call is for
        "Add, hold, remove, or switch agents in a call." => {
            tr!("Add, hold, remove, or switch agents in a call.")
        }
        // i18n: Modules, title of a place a module shows (noun): the notification of a call
        "Incoming call" => tr!("Incoming call"),
        // i18n: Modules, what the notification of a call is for
        "Answer a call from an agent." => tr!("Answer a call from an agent."),
        "Car mode" => tr!("Car mode"),
        // i18n: Modules, what the Car mode settings are for
        "Configure the spoken interaction used while driving." => {
            tr!("Configure the spoken interaction used while driving.")
        }
        "Dashboards" => tr!("Dashboards"),
        // i18n: Modules, what the Dashboards page is for; HTML is the file format
        "Open published native or HTML dashboards." => {
            tr!("Open published native or HTML dashboards.")
        }
        // i18n: Modules, what the Flic settings are for: Flic is a brand of small wireless buttons
        "Configure paired button actions." => tr!("Configure paired button actions."),
        "Goals" => tr!("Goals"),
        // i18n: Modules, what an agent's goal in the chat shows
        "Read a goal's status, next step, and evidence." => {
            tr!("Read a goal's status, next step, and evidence.")
        }
        // i18n: Modules, name of a janitor (noun): it keeps the agents' goals up to date
        "Goal keeper" => tr!("Goal keeper"),
        // i18n: Modules, what the Goal keeper janitor does
        "Keep active goals current from what their agents do. Ask you when a quiet goal needs your decision." => {
            tr!("Keep active goals current from what their agents do. Ask you when a quiet goal needs your decision.")
        }
        "Intentions" => tr!("Intentions"),
        // i18n: Modules, what the Intentions page is for
        "Review tracked requests, progress, and evidence." => {
            tr!("Review tracked requests, progress, and evidence.")
        }
        // i18n: Modules, name of a janitor (noun): it notes what you ask your agents for
        "Intention capture" => tr!("Intention capture"),
        // i18n: Modules, what the Intention capture janitor does
        "Run the Intentions Janitor agent on committed chat activity to capture requests, merge follow-ups, and verify completion." => {
            tr!("Run the Intentions Janitor agent on committed chat activity to capture requests, merge follow-ups, and verify completion.")
        }
        // i18n: Modules, name of a janitor (noun): it finds decisions an agent waits for
        "Decision catcher" => tr!("Decision catcher"),
        // i18n: Modules, what the Decision catcher janitor does
        "Catch missed approvals and concrete choices an agent needs before acting." => {
            tr!("Catch missed approvals and concrete choices an agent needs before acting.")
        }
        // i18n: Modules, name of a janitor (noun): it tidies old intentions and questions
        "Intentions and Q&A hygiene" => tr!("Intentions and Q&A hygiene"),
        // i18n: Modules, what the hygiene janitor does; git is a program, status-fork a Pod command
        "Run the Intentions Janitor agent to investigate open items with full chat history, git/files, and status-fork." => {
            tr!("Run the Intentions Janitor agent to investigate open items with full chat history, git/files, and status-fork.")
        }
        // i18n: Modules, name of a janitor (noun): it looks at intentions nobody works on
        "Idle intention check" => tr!("Idle intention check"),
        // i18n: Modules, what the Idle intention check janitor does
        "Wake the hygiene sweep when the owner agent and its helpers have gone idle with intentions still open." => {
            tr!("Wake the hygiene sweep when the owner agent and its helpers have gone idle with intentions still open.")
        }
        "Janitors" => tr!("Janitors"),
        // i18n: Modules, what the Janitors page is for
        "Configure maintenance agents and inspect their run history." => {
            tr!("Configure maintenance agents and inspect their run history.")
        }
        // i18n: Modules, title of a place a module shows (noun)
        "Meeting recording" => tr!("Meeting recording"),
        // i18n: Modules, what meeting recording does
        "Record and transcribe a meeting." => tr!("Record and transcribe a meeting."),
        // i18n: Modules, what Oracle does: Oracle is the voice assistant's name
        "Talk to Oracle and reach an agent by voice." => {
            tr!("Talk to Oracle and reach an agent by voice.")
        }
        "Recordings" => tr!("Recordings"),
        // i18n: Modules, what the Recordings page is for; pod-recordings is the name of a skill
        "Record audio, sync automatically to the computer, play and search recordings, and give agents access to audio files with pod-recordings." => {
            tr!("Record audio, sync automatically to the computer, play and search recordings, and give agents access to audio files with pod-recordings.")
        }
        "Stories" => tr!("Stories"),
        // i18n: Modules, what the row of Stories is for
        "Open stories published to the story strip." => {
            tr!("Open stories published to the story strip.")
        }
        // i18n: Modules, name of a janitor (noun): it writes Stories about what agents did
        "Storyteller" => tr!("Storyteller"),
        // i18n: Modules, what the Storyteller janitor does
        "Spot genuinely cool, surprising, or brag-worthy moments in finished agent turns and post short Stories in the agent's own voice." => {
            tr!("Spot genuinely cool, surprising, or brag-worthy moments in finished agent turns and post short Stories in the agent's own voice.")
        }
        // i18n: Modules, name of a janitor (noun): it does what you ask for in passing while you record your thoughts
        "Stream of Thought" => tr!("Stream of Thought"),
        // i18n: Modules, what the Stream of Thought janitor does; its Live Agent is what listens while a recording runs
        "Read what you say while a recording runs with its Live Agent on, and do what you ask for in passing." => {
            tr!("Read what you say while a recording runs with its Live Agent on, and do what you ask for in passing.")
        }
        // i18n: Modules, name of a janitor (noun): it listens along with a recording for the janitor Stream of Thought
        "Stream of Thought listener" => tr!("Stream of Thought listener"),
        // i18n: Modules, what the Stream of Thought listener does; "such a recording" is one with its Live Agent on
        "Listen to every word of such a recording, and wake Stream of Thought when you may be asking for something. Switched off, Stream of Thought reads every word itself." => {
            tr!("Listen to every word of such a recording, and wake Stream of Thought when you may be asking for something. Switched off, Stream of Thought reads every word itself.")
        }
        "Voice" => tr!("Voice"),
        // i18n: Modules, title of a place a module shows (noun)
        "Voice input and playback" => tr!("Voice input and playback"),
        // i18n: Modules, what voice input and playback does
        "Dictate a message and listen to spoken replies." => {
            tr!("Dictate a message and listen to spoken replies.")
        }
        // i18n: Modules, what the Voice settings are for
        "Configure speech engines, voice adapters, and transcription." => {
            tr!("Configure speech engines, voice adapters, and transcription.")
        }
        // i18n: Modules, what the Pod app on a watch does
        "Record a voice message and review its delivery." => {
            tr!("Record a voice message and review its delivery.")
        }
        // i18n: Modules, title of a place a module shows (noun): a widget on the iPhone's Home Screen
        "iOS Home Screen Widget" => tr!("iOS Home Screen widget"),
        // i18n: Modules, what a widget on the Home Screen does
        "Place a native widget on the Home Screen." => {
            tr!("Place a native widget on the Home Screen.")
        }
        // i18n: Modules, title of a place a module shows (noun): a widget inside a chat
        "In-Chat Preview" => tr!("Preview in the chat"),
        // i18n: Modules, what a widget inside a chat does
        "Open and interact with a widget in a conversation." => {
            tr!("Open and interact with a widget in a conversation.")
        }
        // i18n: Modules, title of a place a module shows (noun): the list of widgets
        "Widgets Manager" => tr!("Widget manager"),
        // i18n: Modules, what the list of widgets is for
        "Browse and manage published widgets." => tr!("Browse and manage published widgets."),
        other => other.to_owned(),
    }
}
