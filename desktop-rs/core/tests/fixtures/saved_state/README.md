A layout and drafts as the desktop app saved them at 6dbfdab6c3, before a pane
could hold a teammate's chat. They were written by the app's own engine against
the address `http://127.0.0.1:9`: three workspaces, a chat on another paired
Host, a room of two agents, a zoomed pane, an open artifact panel (which is
never saved), three drafts and one attachment. They must keep loading as they
are, so never regenerate them with a newer build.
