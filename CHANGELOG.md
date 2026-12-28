# Changelog

All notable changes to Stashpad are documented in this file.

The format follows [Keep a Changelog](https://keepachangelog.com/en/1.1.0/), and versioning
follows [Semantic Versioning](https://semver.org/). The GitHub release body **and the update
notes shown inside the app** are extracted from the `## [x.y.z]` heading matching `version` in
`package.json` — see `scripts/release-notes.sh` and `.github/workflows/release.yml`. Keep the
headings exact for that to keep working, and write the entries for the person reading the update
popover, not for the person who wrote the commit.

## [Unreleased]

## [1.13.2] - 2026-12-28

### Changed

- **Picking a context by hand no longer turns the automatic detection off.** One look into another
  project meant switching the detection back on afterwards. What you pick now stays until you go to
  a window that belongs to a context, also if it is the one you came from; a window without a
  context leaves it alone. If you prefer it as it was, turn off "Keep detecting after a manual
  switch" in the settings under the detection
- Stashpad shows the context of a window sooner after you switch to it, as it no longer asks for it
  once a second

### Security

- **On Linux, the library that talks to other programs over D-Bus is brought up to date with its
  security fix.** Another program in your session could send a message that stopped Stashpad from
  receiving any more of them, such as the one that brings its window up when you start it a second
  time. Nothing could be read or changed that way, and Windows and macOS were not affected

## [1.13.1] - 2026-12-24

### Changed

- **The dot next to the context is gone.** It showed whether the context switches by itself, which
  the line above the name says in words. In a narrow window the Stashpad icon is there instead

### Fixed

- **The title bar on a Mac is on one line.** The window buttons and the name of the context sat a
  little higher than the symbols on the right. The name is level now on Windows and Linux as well
- **The menu bar on a Mac says Stashpad with a capital S.** So do the entries for hiding the app and
  for what it is about, which now also follow the language of the app

## [1.13.0] - 2026-12-24

### Added

- **What you are writing survives an update, a crash and Cmd+Q.** The text in the editor was only in
  the window, so installing an update threw it away without asking, and so did quitting with the
  keyboard on a Mac. Stashpad now keeps it on your device while you type, with its attachments and
  with the stashes you are editing, and it is there again at the next start. If you close the window
  yourself you are still asked, and what you discard is gone
- **The key for your AI provider can be removed.** Emptying the field kept it, as the field never
  shows the saved one. There is a button for it now, and the key is gone from the credential store,
  the settings and the running app. After a look at another provider the field also no longer says a
  key is saved when it is not

### Changed

- **Cloud sync no longer depends on the window.** What to send, when, and which version wins was
  decided in the part of the app that draws the interface, so a window that hung or was reloaded
  took syncing down with it. It now runs in the background part, and so do downloading attachments,
  putting together what a copy holds, and creating, changing and moving stashes. Nothing changes in
  how you use it
- **On a Mac, Stashpad has the window buttons every other app has.** Close, minimise and zoom are now
  the system's own, on the left inside the header, and replace the two that Stashpad drew on the
  right. The window gets the rounded corners that go with them and can fill the screen. On Windows
  and Linux the buttons stay where they were
- **Text is drawn in your system's own font.** Latin text came out in the font meant for Chinese,
  such as Microsoft YaHei on Windows, because it was named first. It is now Segoe UI on Windows, San
  Francisco on a Mac and whatever your desktop is set to on Linux. Chinese text looks as before
- **The expanded editor and the dialogs leave the header free.** They used to cover it, so with the
  editor expanded you could not move or close the window, nor switch the context. They now open
  below it. The header of the settings and the contexts is as tall as the one of the main view
- **An exported context comes back exactly as it was.** Importing one split a note at every heading
  of the third level, removed its blank lines, dropped its horizontal rules and forgot the version
  written by AI. The file now says where each stash ends. Exports you made since version 1.9 are read
  better as well; older ones do not say which headings are yours, so they come in as before
- **You put back a download of your account one context at a time.** The notes for 1.8.0 said that
  Stashpad reads the `export.json` of the account page, but there never was a way to do it in the
  app. The download now also has a file for each context, which you import like any other export. If
  your account is encrypted, that is the readable download you get with your recovery code
- **One limit for the size of a file: 256 MB.** Files over 20 MB were turned down by the button on a
  stash and accepted everywhere else, and those too large for the cloud were tried again and again
  without ever arriving. Whichever way a file comes in, it is now checked the same way, and you are
  told right away
- **Turning on encryption makes sure you have saved the recovery code.** The question named the
  group to type and the whole code stood above it. The code is hidden for the question now, and it
  asks for a different group each time. One click shows the code again

### Fixed

- **Changing accounts no longer encrypts your stashes with the old account's key.** If you signed out
  of an encrypted account and linked another one without restarting Stashpad, everything was sent to
  the new account sealed with a key it does not have, and no device could open it there. The key is
  now tied to its account and is dropped with it
- **Your settings can no longer be replaced by the defaults.** If the settings file could not be read
  when Stashpad started, because a virus scanner held it for a moment for example, the next change
  wrote the defaults over it, and you were signed out and without your AI provider. Stashpad now
  tries again and keeps the old file next to the new one. Two changes shortly after one another also
  no longer undo each other
- **Without a system key store, sync works again once you have entered the passphrase.** On such a
  Linux system you stayed signed out until the next start, and a change in the settings before you
  entered it deleted the cloud sign-in and the AI key. If you have forgotten the passphrase you can
  now start over, or go on without it for the time being
- **A stash waits for its attachments.** If you saved while a large file or a picture was still being
  added, the stash went without it. The file turned up in the next one, which then could not be saved.
  The editor now shows what is still being added, and saving waits for it. If a file cannot be added
  you see that before anything is saved. Text you type while a stash is being saved stays in the
  editor for the next one
- **An edit no longer overwrites what changed elsewhere.** If another device or an assistant changed a
  stash while you were editing it, saving replaced their text without a word. Stashpad now shows you
  the other text and asks
- **“Clear completed” and “Complete all” act on what they name.** With automatic context detection the
  context could change while the question was open, and the answer then went to the new one. The
  question now names the context and says how many stashes it is about. With a filter or a search
  active both are hidden, because they always meant the whole context
- **Text in angle brackets is no longer missing on the card.** Something like `<instructions>` was not
  shown, though it was there when you copied the stash, and after a `<title>` or `<script>` the whole
  rest was gone. You now see it as you typed it
- **Typing Chinese, Japanese and Korean no longer sets off shortcuts.** The Enter that takes a
  suggestion of the input method also saved, picked a tag or jumped to the next search result, and
  Escape closed the editor
- **AI results are complete, and newer OpenAI models work.** A long stash came back cut off and
  replaced the text on the card. The limit now grows with the text, and if the provider still stops
  early you get a message instead of half a text. OpenAI's newer models refused every request because
  of settings they no longer accept
- **A single stash can no longer freeze the window.** Rendering a large log with many asterisks took
  minutes, and again at every start. Such a text is now shown as it is
- **Contexts changed on another device show up without a restart.** New ones were missing from the
  list, and if the one in use had been deleted nothing could be saved in it any more. Stashpad now
  changes to the default context
- **A `stashpad://` link opens its stash once.** After the settings had been open it jumped to the
  stash of the last link again, and a link that came in while they were open was lost
- **A changed text no longer stays hidden behind the AI's version.** The card shows and copies the
  version written by AI, and kept doing so after you had edited the stash, so your change was nowhere
  to be seen. That version is now dropped when the text it was made from changes
- The settings show the address of the account this installation is linked to
- Videos play in the preview on Windows again
- The preview opened from the editor can be paged through all files of the stash
- **An installation whose key has been lost can be let back in.** When the key could no longer be
  opened, neither an approval from another device nor the recovery code helped. It now gets a new one
  and asks to be approved again
- **The recovery code lets an installation in for good.** It only opened your stashes until you quit
  Stashpad and was asked for again at every start. If your other computer was gone, you could never
  approve a new installation again
- **An attachment you add while editing belongs to the stash only when you save.** It was sent to your
  other devices straight away and stayed there when you discarded the edit
- **Starting Stashpad a second time no longer clears your completed stashes.** With "clear on
  restart", the second start cleaned up the queue of the window that was already open
- **You are told when the database cannot be opened.** Stashpad closed again on every start without a
  word. It now shows what is wrong and where the file is, and leaves the file alone
- **An edit you have not saved survives leaving the stash.** Switching the context, which also
  happens by itself when another window matches a rule, opening the settings, searching or filtering
  threw away what you had typed into a stash. It is now still there when you come back, and closing
  the window asks first. It is kept until you quit Stashpad, not beyond that
- **An edit on one device no longer deletes an attachment another device has just added.** A device
  that had not heard of the file yet listed the stash without it, and the cloud took that for a
  removal. Taking an attachment out is now sent as just that
- **Turning on encryption can no longer leave you unable to sync.** If you left the settings before
  confirming the recovery code, the code was gone, there was no way to get another one, and nothing
  you changed reached the cloud while Stashpad reported success. You are now asked before leaving,
  can make a new code at any time until one is confirmed, and are told when the cloud refuses
  changes
- **A large amount of changes no longer stops the sync for good.** Everything went out in one request,
  and when that was too large the cloud refused it, every time anew. It is now sent in parts, so a
  first sync that breaks off goes on where it stopped
- **What you delete on one device stays deleted.** A device that had been away for longer than the
  cloud remembers deletions kept the stash, and brought it back everywhere with the next edit. The
  same went for an attachment you had taken out. Both now disappear there as well, and only what
  that device has not sent yet is kept
- **After you erase your cloud data, your devices send everything again.** They believed it was still
  there, so the cloud stayed empty except for what you changed afterwards. Files are also uploaded to
  an account you link later, which only got the stashes before
- **Two edits within the same second no longer leave your devices with different texts.** Each kept
  its own version and reported success. The one in the cloud now counts for all of them, and an edit
  is always newer than the version you made it to, even if the clock of another device is ahead
- **You are told when something in the cloud cannot be decrypted.** Such an entry was mentioned once
  and then never again. The settings now keep saying how many there are, and Stashpad fetches them
  again as soon as it has the right key. They also say how many changes the cloud refused
- **A sync that failed is tried again soon.** After a short interruption it took up to 15 minutes until
  you saw what had changed on another device
- **Switching to a context no longer undoes changes made to it elsewhere.** The switch counted as an
  edit, so an older name, description or set of rules replaced what another device or an agent had
  just written, and a deleted context came back empty. When a context was last used now stays on
  each device
- **A stash that could not be saved stays in the editor.** If writing it down failed, Stashpad
  emptied the editor as if all was well, and the text was gone. It now stays where it is and you are
  told why. Completing, moving, sorting and deleting also say so when they did not work
- **What you type while a sync is running is no longer lost.** If another device had changed the
  same stash, its version could arrive a moment after you had started editing and replace what you
  had just written, and the lost text was never sent anywhere. The same went for a context. The
  newer version is now kept, and an attachment added on another device arrives without bringing an
  older text along with it
- **Completing or moving a stash changes nothing else about it.** Both also wrote back the text as
  the window last knew it, which could undo an edit that had just arrived from another device
- **A copy in another context has its attachments.** Holding Shift while moving a stash copied the
  text and silently left the files behind. The copy now gets files of its own, and waits for those
  that are still being downloaded. Copies you made earlier stay without them
- **Changes made during a sync are sent right afterwards.** They could wait up to 15 minutes, as did
  an account you had just switched to encryption
- **"Complete all" completes your stashes again.** It asked for confirmation and then changed
  nothing
- **The empty editor names the right keys for saving.** It said Cmd+Enter on every system, also on
  Windows and Linux, where it is Ctrl+Enter
- **A dialog that is taller than the window can be scrolled.** On a Linux system without a key store,
  the buttons for setting the passphrase lay below the edge of a window of the usual size
- A tooltip no longer stays behind in the top left corner when you click a button right after
  reaching it, as with the gear that opens the settings
- **Linking a different account sends it all of your stashes.** When a session had expired and you
  linked another account without signing out first, that account only ever received what you changed
  from then on
- **Copying without tags takes out the tags and nothing else.** A tag with an umlaut or in another
  script lost only its first letters, so `#größe` left `öße` behind, while `#fff`, `#include` in a
  code block and the end of a web address were removed although they are no tags. A stash that
  mentioned `TAGS:` anywhere was cut off right there. Such tags now also get a proper badge, and are
  found by the filter and the suggestions while you type
- **Attachments that are still downloading are treated as attachments.** They could not be removed
  from a stash, the attachment filter did not count them, and dragging or copying a stash passed on an
  empty path for them. A copy now says which files are not on this device yet
- **Files of a deleted stash are no longer downloaded again.** The next sync fetched the attachments
  you had just got rid of, and they stayed on the disk
- **An attachment you add and take out again before saving is really gone.** It came back on a stash
  you were editing, and its file stayed on the disk
- Deleting a stash that was moved from another context now also deletes its files from the disk
- With new stashes set to go to the bottom, a stash you complete or open again goes there too,
  instead of keeping its old place
- The window for moving a stash has its title in your language
- A subscription that ends while Stashpad is linked now stops syncing and shows the upgrade option,
  instead of failing with the same error every few minutes
- The first sync on a new device no longer sends everything twice, and no longer adds the two
  introductory notes to an account that already has stashes
- An attachment with a very long name, or one that Windows does not allow, can be saved and exported
- When another device has changed an attachment, the old file stays usable until the new one is here
- **A large attachment no longer holds up everything else.** Files were sent in the middle of a
  sync, so while one was on its way your text went neither out nor in. They are now transferred
  beside it. A large file on a slow line is no longer broken off after five minutes either, only to
  begin again from the start
- **You are told when your cloud storage is full.** It looked like an upload that would be tried
  again in a minute. Stashpad now says what is wrong, for as long as it is, and that your text goes
  on syncing
- **Notifications from your other devices keep coming when Stashpad runs for weeks.** After 30 days
  without a restart, a change made elsewhere took up to 15 minutes to arrive
- **Files of a stash you deleted on another device are deleted here too.** The stash was gone from
  the list, but its attachments stayed on the disk where nothing led to them any more. Those that
  are left from before are removed at the next start
- **A backup of the Stashpad folder works on another computer.** Under another user name every
  attachment looked broken, although all of the files were there
- A description you removed from a context on one device is now removed on the others as well
- A device whose clock is far ahead no longer keeps every other device from changing the order of
  the stashes
- Clearing many completed stashes with attachments no longer holds up the rest of the app
- While a subscription is paused, Stashpad shows that syncing rests instead of an error
- **Calling off an import leaves everything as it was.** The name, description and rules you had
  chosen to take over stayed in the context, and pressing Escape while the files were copied brought
  in the stashes without them
- **You are told when a setting could not be saved.** With the disk full or the file held by another
  program the change worked until the next start and was then gone
- **A machine without a credential store asks about a passphrase only once.** Whoever chose to work
  without one was asked again at every start
- The volume of the video preview is remembered. The next change of any setting used to put the old
  one back
- A preview reads only the part of a file it shows, so pointing at a huge file in a project folder
  no longer loads all of it
- A recovery code is accepted when the last group was written with an O for a zero, or an I or L for
  a one
- Checking a large import for duplicates is quicker, and files of an import that was broken off are
  removed
- **Shortcuts do what the settings say.** Switching contexts with a function key, an arrow, the
  space bar or the Windows key was recorded and never worked, and one with Shift also answered
  without it. A single letter is no longer accepted: as the shortcut that shows Stashpad, it could
  not be typed in any other program
- **The context switcher goes by what has the focus.** Whoever used Tab to reach a context and
  pressed Enter got the one marked before, and a stash was moved to the wrong place. Calling off a
  move in some ways also left it waiting for the next context you picked
- **Tags have their colors in the installed app.** They were missing there in the text of a stash.
  In the light theme on a system set to dark, the tags on a card are readable again
- **The preview of an attachment tells you when it cannot show it.** It went on loading forever, or
  kept the previous picture when you moved on to a file that is not on this device yet
- **Clearing completed stashes no longer freezes the window** when a few hundred have piled up
- The preset for Azure OpenAI has the complete address, and the field for the model says what Azure
  expects there
- An update you installed by hand is noticed, and an older version is no longer offered as an update
- Enhancing a stash with AI no longer removes a line beginning with `tags:` from the middle of the
  text
- A filter for a tag goes when its last stash does, also when another tag begins the same way, and a
  web address with a `#` no longer brings up the suggestions for tags
- Edit, move and delete show up on a card when you reach them with the keyboard, an empty context
  description can be started with it, and Enter on a link in a stash no longer copies the stash
- Deleting a completed stash with Shift skips the question, as it does for the others
- You are told when copying a stash did not work
- The dialogs for the passphrase and for signing in have the focus from the start and keep it
- Dates and sizes follow the language of the app, and a few texts that were always English or showed
  an internal name are translated
- An umlaut or an accent typed into the recovery code is reported as a wrong code. In one place of
  the code it stopped the check altogether, and the encryption settings stayed locked until you
  opened them again

### Security

- **The key of an AI provider is no longer sent to another one.** If you chose a different provider
  without entering a key for it, the one of the provider before came back at the next start and went
  out with your requests. It is now deleted when you switch
- **Encryption no longer trusts whatever key the server hands out.** An installation believed the
  server at every start about which key your account has, so somebody who had taken over the server
  could have given it one of their own and read what you wrote from then on. It now remembers the key
  and refuses any other. Only the first time, when you approve a new installation, does it still have
  to believe the server
- **A link in a stash can no longer take the place of the app.** A click on one that was written in an
  unusual way, such as `HTTPS://` in capitals, opened the page in Stashpad's own window, with nothing
  to tell the two apart. The window now refuses to show anything but Stashpad, and text in a stash
  can no longer bring a layout of its own that covers the app
- **Nothing is sent unencrypted from a device that is still waiting for approval.** On an encrypted
  account, an installation without the key could send its stashes in plain text. It now waits for the
  key, and remembers that the account is encrypted even if the server claims otherwise
- **A device you removed no longer gets your encrypted stashes back.** Linking it again was enough,
  nobody had to approve it. It now starts like a new one, and forgets the key as soon as the cloud
  turns it away
- **Nobody can lock you out of your encrypted account with a stolen session.** Being signed in was
  enough to replace the recovery code and the key of every device with something useless. That now
  takes the account's key itself, and what you have keeps working until its replacement is approved.
  You also get an email when your recovery code was used
- **Signing out also signs the device out in the cloud.** Its access stayed valid until you removed the
  device on the account page. Without a connection you still have to do that yourself
- **An import tells you which project folder it links.** A file from somebody else could connect the
  context to any folder on your computer without a word. The folder is now shown before you import,
  and folders on the network are left out
- **On Linux, other users of the computer cannot read your Stashpad folder.** It could be open to them,
  depending on the system. That is corrected at the next start
- **On a Mac, an image dragged from a browser can only become an image.** The server it came from
  could choose the ending of the file, and with a prepared one write a file of its choice into your
  home folder. Only known image types are accepted now
- **The log no longer contains anything you would not want to pass on.** The names of uploaded files
  were in it, and after an interrupted transfer a link that opened the file for an hour. On Windows
  and Linux so was the code from linking your account
- **Signing out also forgets the passphrase of this device.** Where Stashpad was told to remember
  it, the copy stayed on the computer, and with it the key to what else is stored there
- **Your files are encrypted once, and only those you attached.** Every start asked the server again
  for older files to encrypt, and took its word for what they were called. An attacker in control of
  the server could have had a file of their own passed off as yours
- A server that never stops sending can no longer fill the memory during a download
- **A stash that begins like an encrypted one is encrypted as well.** Whoever pasted such a text
  from a log and wrote underneath it had that stash sent in readable form, and it never synced
- A small archive that unpacks to an enormous amount of data can no longer fill the disk while it is
  only being looked at
- **An update has to be signed for the very version it announces.** Whoever could change the list of
  updates, but not sign one, was able to offer an older Stashpad with a known flaw as the newest
- "Show in folder" opens only at files Stashpad keeps or you gave it, and the window can no longer
  have programs started for it

## [1.12.3] - 2026-12-08

### Security

- **The sanitiser that strips scripts from rendered markdown, and the cookie library inside the
  app framework, are brought up to date with their security fixes.** Neither fixed problem could
  be reached through anything Stashpad does today: the sanitiser bypass needs a template mode
  Stashpad never turns on, and the cookie flaw is in encrypted cookies the app does not use. This
  closes them before a future change could make one reachable

## [1.12.2] - 2026-11-10

### Security

- **The libraries that clean up stash content, unpack archives and secure connections are
  brought up to date with their security fixes.** This covers the sanitiser that strips
  scripts from rendered markdown, the archive library behind importing stashes and installing
  updates, and the TLS library behind every connection to the sync server. None of the fixed
  problems could be reached through anything Stashpad does today; this closes them before a
  future change could make one reachable

## [1.12.1] - 2026-11-07

### Changed

- Drafted context descriptions now describe what the project is for rather than its state
  today, and leave out things that go stale quickly, like version numbers and release dates

## [1.12.0] - 2026-11-07

### Added

- **Type `@` to reference a file from your project.** Link a context to its project folder in
  the context manager, and typing `@` in a stash suggests the files in it. Picking one writes
  `@src/app.ts` into the stash, the same form Claude Code uses (paths with spaces are quoted),
  so an AI tool working in that project can open the file directly. Files ignored by
  `.gitignore` are left out. The link is saved only on this device and is never synced, so
  each computer can point at its own copy of the project
- **Stashes show when a referenced file has moved.** In a context with a linked folder, an
  `@path` that no longer exists is shown dashed and underlined, and hovering it suggests a file
  of the same name elsewhere in the project. The stash text itself is never changed
- **Hovering an `@path` previews the file.** The card looks like an attachment's: an image shows
  the picture, a text file its opening lines. Only files the picker lists can be previewed, and
  files named like secrets (`.env`, `*.pem`, SSH keys) show a note instead of their contents.
  Videos in a project folder show only their name
- Exporting a context includes its project folder. Importing restores the link when that folder
  exists on this device, and skips it otherwise. Signing out asks whether to keep this device's
  folder links, and keeps them by default
- **A context can draft its own description from its project folder.** With a folder linked and
  AI set up, a "Suggest description" button in the context manager reads the folder's README,
  `AGENTS.md` and project files (`package.json`, `Cargo.toml` and similar, each cut short) plus
  the names in its top level, and asks your AI provider to summarise them. First you see exactly
  which files would be sent and to which provider, and nothing leaves your machine until you
  confirm; with Apple Intelligence it stays on the device. The result is only a proposal: you
  can edit it, then use it as the description or discard it
- **Auto-switch rules can match the name of the context's project folder.** Write `{folder}` in
  a rule's value, for example `{folder} - Visual Studio Code`, and it stands for the name of the
  folder linked to that context on this device. One rule then works for every project, and each
  computer can keep its folder wherever it likes. A rule that uses it matches nothing, rather
  than everything, on a computer where the context has no folder, and the context manager says
  so beside the rule. In a regular expression the folder name is taken literally, so a folder
  called `c++` is not read as a pattern

## [1.11.6] - 2026-11-05

### Fixed

- **The list and heading shortcuts work on an empty line again.** Pressing Ctrl+Shift+8,
  Ctrl+Shift+7 or Ctrl+Alt+3 (Cmd on macOS) on an empty line did nothing, so you had to type
  something first and add the marker afterwards. They now start the bullet, numbered item or
  heading right there, with the cursor after the marker

## [1.11.5] - 2026-11-05

### Fixed

- **Importing an older export no longer swaps day and month.** Archives from before the export
  format changed carry dates the way the exporting computer wrote them, and on a computer set
  to a day-first format such as British English, every stash created up to the 12th of a month
  came back with day and month swapped - 12 March became 3 December. Stashes already imported
  keep the dates they were given

## [1.11.4] - 2026-11-05

### Added

- **A `stashpad://stash/…` link opens that stash in the app.** When you ask an AI assistant to
  show you a stash, it can now hand you a link instead of copying the whole text into the chat.
  Clicking it brings Stashpad forward, switches to the stash's context and scrolls to it. The
  link carries only the stash's id, so it shows nothing on a device that doesn't have the stash

## [1.11.3] - 2026-10-27

### Fixed

- **Logging in again after a cloud session expires works again.** Clicking "Log In Again"
  froze the sign-in dialog and could open hundreds of browser tabs at once: opening the dialog
  kept restarting itself, opening a new sign-in page each time, until the app gave up. It now
  opens the browser once

## [1.11.2] - 2026-10-24

### Fixed
- **Stashpad opens on the context you last used, without showing the default one first.** At
  startup the splash screen gave way before your last context had been restored, so the default
  context flashed up for a moment and was then replaced by the right one

## [1.11.1] - 2026-10-24

### Fixed
- **Your stashes no longer vanish for a few seconds when you come back from Settings.** Returning
  from Settings or the context manager rebuilt the list from nothing, so it showed "queue empty"
  until the stashes had been read again, which took seconds with a large queue. The list now
  comes back at once and refreshes quietly in the background. The same wait is gone at startup:
  the splash screen stays up until your stashes are loaded, and if that early load fails the
  list shows a "Loading stashes…" notice instead of claiming the queue is empty

## [1.11.0] - 2026-10-11

### Added
- **Search your stashes with Cmd+F (Ctrl+F on Windows and Linux).** It searches the current
  context; press it again to search all of them. Unlike finding text on the page, it also
  looks through completed stashes, the hidden part of long stashes, AI-enhanced versions and
  attachment names, and it forgives typos and unfinished words. Matching stashes open up with
  the words marked, and a result from another context takes you there

### Changed
- **When a subscription ends, Stashpad says so instead of showing a sync error.** If the cloud
  no longer counts your account as entitled to sync - a subscription that ran out while the
  app stayed signed in - sync now stops and Settings offers the upgrade, rather than failing
  with the same error every few minutes. A full cloud storage is reported in plain words too
- **A link to a finished stash now looks finished, not deleted.** Links to completed stashes
  were struck through, which read as if the stash were gone. They now show the checkmark in
  green, like the complete button, and so does their hover preview. Strikethrough is kept for
  links to stashes that were deleted. Link labels are also shorter, so a line of them stays
  readable

### Security
- **A synced stash can no longer place files outside Stashpad's own folder.** Stash and
  context ids from the cloud were used as folder names when an attachment was downloaded, so a
  stash pushed with a crafted id could write a file anywhere on every device linked to the
  account - including a folder whose contents run when you sign in. Ids that are not in the
  expected format are now refused when they arrive, and downloads are checked to stay inside
  the attachment cache
- **Stashpad only ever uploads files from its own attachment folder.** A file location
  received through sync was stored and later read by the upload step, so a compromised sync
  server could have named any file on your computer and had it uploaded. Synced attachments no
  longer carry a location, and uploads refuse any file outside the attachment cache
- **A crafted import file can no longer write outside its folder on Windows.** An entry named
  with a drive letter, such as `C:file.dll`, slipped past the check while the file was being
  previewed, before you had confirmed anything. Import files now only accept plain names inside
  the archive
- **Hashtags in a stash can no longer be used to sneak in page elements.** The step that turns
  `#tags` into badges ran after the content was cleaned, and a link title written a particular
  way let text through as real page elements, such as a form or an overlay. Tags are now found
  in the text itself, so the cleaned content stays clean, and tags render exactly as before
- **An encrypted account no longer accepts unencrypted stashes from the server.** While an
  account was being converted, unencrypted records were accepted on purpose, and that stayed
  true after the conversion had finished - so the server could have slipped in content it never
  encrypted. Once your account is fully encrypted, Stashpad now leaves such records out of the
  sync instead of showing them
- **Changing the cloud server address now signs you out of the old one.** Your sign-in used to
  carry over to whatever address was entered, so it would have been sent to that server too.
  The app window can also no longer reach Stashpad's own settings and database files, only
  attachments
- **Your sign-in no longer appears in web addresses during live sync.** The connection that
  tells Stashpad about changes from your other devices carried your session in its address,
  where servers along the way can log it. It now travels in a header instead. This version
  needs the matching update to Stashpad Cloud, which ships with it
- **Only the browser page you opened from Stashpad can link it to an account.** While the link
  dialog was open, any web page could open a Stashpad link of its own and connect the app to
  a different account, so your stashes would sync there. The app now ignores links it did
  not ask for; typing the code by hand works as before
- **Your AI provider key now stays inside Stashpad's backend.** The app window used to hold
  the key and call the provider itself, so it had to be allowed to connect anywhere. The
  backend now makes those requests, the window can no longer reach the network at all, and
  Settings only shows that a key is saved. A saved key is kept for the endpoint it was
  entered for: change the endpoint, and enter the key again
- **Stashpad only reads the files you give it.** The app window could read any file in your
  Downloads, Desktop and Documents folders, and could ask the backend to attach a file from
  anywhere on your computer. Now only files you drop on the window or choose in a file dialog
  can be attached, imported or exported to, and the window itself can no longer read files

## [1.10.2] - 2026-10-05

### Added
- **You can drag images straight from your browser into a stash.** On macOS, an image dropped
  from Chrome, Safari or another browser used to be ignored without a word, because the
  browser hands it over as something other than a file on disk. Stashpad now keeps the
  original file when the browser provides it, and otherwise downloads the image from its
  address. When neither works, it saves the picture as a PNG
- **An attachment that could not be added now says so in the editor.** A small warning sign
  appears next to the attachments, and hovering it lists what went wrong, such as a download
  that failed or a drop with nothing to attach. Click it to dismiss it; it does not get in the
  way of typing

### Changed
- **The log file now records what the app itself reported, and it can no longer grow without
  limit.** Until now, what the interface printed and most of what happens while the app
  starts never reached the log you send us, because an installed app has nowhere to print
  it. Both are written to it now. The log is kept to three files of 512 KB each, so it takes
  about 1.5 MB at most however long Stashpad runs. A development build writes its own
  `stashpad-dev.log`, so it never mixes into the file from the installed app

### Fixed
- **Pasting an image into a stash works again.** Since 1.6.3, a pasted screenshot or copied
  image was silently dropped: nothing appeared and no error was shown. Dropping a large image
  failed the same way when "Resize images" was on, because the shrunk copy is saved the same
  way a pasted image is. Text pastes and files dropped from Finder were not affected
- **The shortcut to show and hide Stashpad works again.** The shortcut set under Settings ›
  Shortcuts was saved but never switched on, on macOS and Windows alike, so pressing it did
  nothing. It now works from the moment Stashpad starts and changes as soon as you pick a new
  one. If Windows reports that another app already uses the combination, Settings says so
  beside the shortcut; macOS does not tell apps about such clashes. A shortcut using the `=`
  key could never work either and has to be set again
- **A file you drop lands where you dropped it.** On a Mac with a Retina display, every drop
  was placed as if it had landed up and to the left of where it really did. A file dropped into
  a stash you were editing could end up in the main editor as well, and a file dropped onto one
  stash in the queue could be attached to a different one, or to none
- Failed attachment saves are now written to the app log, so a problem like the paste failure
  leaves a trace instead of disappearing

## [1.10.1] - 2026-10-01

### Changed
- **Turning on encryption now says what happens to your existing access keys.** A key made
  before encryption cannot read the encrypted account, because it carries no copy of the new
  key, so it has to be replaced afterwards. AI tools connected by signing in, such as a
  Claude connector, are disconnected when you turn encryption on and ask you to connect
  again. Keys you made by hand are kept, and the account page marks the ones to replace

## [1.10.0] - 2026-10-01

### Added
- **Stashpad is now available in Simplified Chinese.** Pick 简体中文 under Settings ›
  General, or leave the language on automatic: a system set to Chinese for mainland China or
  Singapore switches over by itself. A system set to Traditional Chinese (Taiwan, Hong Kong,
  Macau) stays in English, because the translation is in Simplified characters only, and
  you can still choose it by hand

## [1.9.1] - 2026-10-01

### Fixed
- **An Enterprise-billed account no longer syncs on its own, without an assigned seat.**
  The Enterprise tier used to turn on Cloud Sync by itself, so the account a subscription is
  billed to - the owner - got full access before ever assigning themselves one of their own
  seats. Cloud Sync now needs a Pro subscription or an actually assigned Enterprise seat, and
  an owner gets one the same way a teammate does
- **An export's suggested file name carries the right date around midnight.** The name took
  its date from UTC and its time from your own clock, so an export made in the hours between
  your midnight and UTC's was named with the day before or the day after. Both now come from
  your own calendar

## [1.9.0] - 2026-09-27

### Added
- **A stash can now link to other stashes in the same context.** Type `>>` in the editor and
  pick one. The link shows as a chip with the other stash's current first line. Hover it to
  preview that stash, or click it to scroll there. A completed stash is unfolded first, and a
  stash that was moved is followed into its new context. A deleted stash's link stays in the
  text, marked as gone, and deleting a stash that others link to warns you first
- **Copying a stash to an AI tool brings the stashes it links to.** Each linked stash is added
  under the text, one level deep, up to 2,000 characters each and 8,000 in all. A longer one
  is cut short, and its full text is saved as a file listed next to the attachments. Links
  inside a linked stash are not followed
- **Auto Clear Completed keeps completed stashes that an open stash still links to.** They
  are cleared as usual once that stash is completed too. Only a direct link from an open
  stash counts, so a chain of old completed stashes cannot keep each other forever.
  Clearing completed stashes by hand still clears them all, after a warning

### Fixed
- **Attachment previews stay inside a narrow window.** Hovering an attachment near the edge
  of the window pushed its preview further off the edge instead of back in, so part of the
  picture or text was cut off. This applies to attachments in the queue and in the editor
- **Importing a context whose rules match your current ones no longer reports a conflict.**
  The check compared the imported and current rules as JSON text, and an export writes a
  rule's fields in a different order than the app does - so any context with auto-switch
  rules was flagged as conflicting with itself on every import, asking you to pick between
  two copies of the same rule
- **Export, import and confirmation dialogs no longer touch the window edges on a narrow
  window.** Each had a maximum width but no side margin, so below about 670px wide the panel
  ran edge to edge with no gap on either side

## [1.8.10] - 2026-09-27

### Changed
- **Deleting a context now deletes the stashes in it, and the confirmation says how many.**
  They used to stay behind, filed under a context that no longer existed: no view showed
  them, yet they were still stored, counted and synced. Deleted stashes stay recoverable on
  the cloud for about 30 days. The Default context still cannot be deleted

### Fixed
- **Importing a `.zip` export now actually finds its attachments.** The importer looked for
  each file under the *new* id an imported stash gets, which is never the id the archive was
  written with, so no attachment from an export ever survived an import. Older exports still
  import correctly
- **Exporting a context with two attachments of the same name no longer fails silently.**
  Two pasted screenshots, both called `image.png`, made the export archive stop after the
  first one - and the dialog gave no sign anything had gone wrong. Files are now named by
  attachment id inside the archive, so a repeated name no longer collides
- **An export refuses to leave a file out rather than write an incomplete archive.** An
  attachment synced from another device but not yet downloaded used to be dropped from the
  archive while the document still linked to it. The export now fetches anything missing
  and tries again, or says exactly which file it could not include
- **A failed export or import now shows why, instead of leaving the dialog open with nothing
  said.** Both used to fail silently to the console
- **Stashes left behind by an earlier context deletion are cleaned up.** After this update,
  any stash still filed under a deleted context - on this device or in the cloud - is deleted
  like its context was. You could not see these stashes anyway
- **Every stash now belongs to a context, the same way here and in the cloud.** A stash
  saved by an older version, imported from an older export, or created by an AI agent could
  end up with no context at all. The queue showed it under Default, but clearing completed
  stashes there, exporting, and the cloud all missed it. Such a stash is now filed under
  Default everywhere

## [1.8.9] - 2026-09-26

### Security
- **Attaching a file to an encrypted stash no longer risks its key.** On an account with
  encryption on, syncing a stash right after adding an attachment to it could overwrite that
  file's encryption key with a copy of its plain name and size - which destroyed the key.
  The file then looked broken on every other device, and only the one that uploaded it still
  had a readable copy. Cloud sync no longer sends an attachment's name, size or type on an
  ordinary sync; only the upload itself sets them
- **Files attached before encryption was turned on are re-encrypted automatically.** They
  used to stay readable on the server indefinitely, because nothing re-uploaded them once
  encryption was on. A few are now re-encrypted in the background after each sync until
  none are left
- An uploaded file's type is no longer sent to cloud storage in the clear on an encrypted
  account

## [1.8.8] - 2026-09-25

### Changed
- **Approving a new computer is a tick, not a retyped code.** You had to read the sixteen
  characters off one screen and type them into the other before the approve button would
  appear. Your eyes had already done the comparing; the typing only added a chance to
  mistype it and be told the codes did not match when they did. The code is shown large
  enough to read across a desk, and you confirm it matches with a checkbox
- **Long stashes fold up in the queue.** A plan an agent filed through the MCP server, or a
  stash after AI enhancement, could run to several screens, and scrolling past one to reach
  the next item was most of the work of using the queue. A stash that is clearly taller
  than the cap now stops at a fixed height with a fade, and Show more opens it, Show less
  folds it back. Short stashes look exactly as before

### Fixed
- **A computer waiting to be let in notices when it has been.** After approving it from the
  other machine, the one that was waiting went on saying it was waiting - the only way to
  find out it had worked was to close the settings and open them again, which reads as the
  approval having failed. It now picks the key up on its own, within a few seconds

### Security
- **The libraries built into the app are brought up to date with their security fixes.** This
  covers the framework that hosts the app's window, the updater's archive unpacking, and the
  TLS and certificate checks behind every connection to the sync server. None of the fixed
  problems could be reached through anything Stashpad does today; this closes them before a
  future change could make one reachable. The Linux build keeps one older GTK component with
  a minor warning against it, until the framework moves off it

## [1.8.7] - 2026-09-24

### Fixed
- **A second computer can actually be approved now.** The settings said to approve a new
  installation from one that already has the key, and that request was never going to
  arrive: a new installation never told the server it existed, so it never appeared on the
  other machine's list and there was nothing to approve. Typing the recovery code was the
  only way in, on every machine, every time. An installation that cannot read your stashes
  now announces itself, and the machine that can read them offers it for approval with the
  two fingerprints to compare
- **The encryption settings no longer say your key is here and missing in the same breath.**
  One line reported that this machine's own key was in the system keychain, and the next said
  the installation did not have the key yet. Two different keys, both called "the key": one
  protects what is stored on this computer, the other is what decrypts your stashes. They are
  named apart now

## [1.8.6] - 2026-09-22

### Fixed
- **Stashpad can use the keychain on macOS at all now.** It never could. Every secret - the
  AI provider key, the cloud sign-in, the encryption key - was stored under a label that
  macOS does not accept in that position, so the request was refused before the keychain was
  ever reached and Stashpad quietly fell back to asking for a device passphrase. With no
  passphrase set, nothing could be saved: the cloud token was dropped on every start, which
  is why a Mac kept signing itself out and syncing kept failing with an authorisation error.
  Linux and Windows were never affected and their stored secrets are untouched
- **The encryption error is legible again.** It was drawn in a red meant for use *behind*
  white text, so on the dark settings page it came out almost black on near-black - the
  message was there and could not be read. It now matches the red the sync panel already
  used
- **You can set a device passphrase from the encryption settings.** The error asks for one,
  and there was nowhere to do it: the dialog only ever appeared on its own at startup, and
  choosing "work locally without one" put it permanently out of reach while the message kept
  telling you to set it. There is a button for it now, and it still works after you have
  said no once
- **Encryption really does unlock itself on startup now.** 1.8.5 said it had fixed this and
  had not: the code that reopens your key as the app starts was added to a startup hook that
  never ran, because a second, empty one further down the file had been quietly replacing it
  since long before any of this. So the app still came up unable to read your synced stashes
  until you opened the encryption settings, and still asked for the recovery code you should
  never have needed. Your keys were correct the whole time and nothing needed re-approving -
  they were simply never opened
- **Your window transparency setting applies when the app starts, not only when you change
  it.** It was set from the same hook, so a fresh start ignored what you had saved and the
  window only looked right again after you touched the setting. On macOS the menu took the
  app's language the same way, and had the same problem

## [1.8.5] - 2026-09-22

### Fixed
- **Encryption stops asking for your recovery code every time you open the app.** The key
  that reads your stashes is held in memory only and has to be unlocked again on each start,
  from the installation key already sitting in your system keychain - but nothing did that
  unless you happened to open the encryption settings. Until you did, the app was locked:
  syncing was refused with a message telling you to update Stashpad when you were already on
  the newest version, and the settings page offered the recovery code, asking you to type
  thirteen groups to get out of a lock that need never have happened. It now unlocks as the
  app starts, again when a connection comes back, and once more before any sync, so a
  machine that was offline or slow to get online is not left locked either. Nothing was ever
  sent to the server unencrypted - it refused those syncs rather than storing anything

## [1.8.4] - 2026-09-21

### Fixed
- **Updating no longer asks for your device passphrase on a machine that has a keychain.**
  Installing an update restarts Stashpad while the previous copy is still shutting down, and
  for a moment both were checking whether this machine has a credential store - using the
  same scratch entry, which each one tidied up afterwards. Whichever got there second found
  its own entry already deleted, concluded there was no keychain and asked for a passphrase,
  and the next ordinary start reported the keychain as working again. Nothing was wrong with
  your keychain and nothing was at risk; the check now uses a name of its own each time
- **The encryption settings no longer claim the keychain is holding a key it is not.** The
  line added in 1.8.3 went by whether the credential store answered at all, not by whether
  your key was actually in it, so a machine where the store works but will not keep the key
  was told everything was fine - with no passphrase offered as a way out

## [1.8.3] - 2026-09-21

### Added
- **The encryption settings say where this installation's key is kept.** One line, under
  Verschlüsselung: your system keychain, or your device passphrase because no keychain could
  be used here, or neither - in which case nothing is saved on this machine at all. Until now
  the only clue was whether you had once been asked for a passphrase, which made a machine
  that has a keychain but failed to use it look exactly like one that has none

### Fixed
- **The encryption progress counts down on its own, with a bar.** It showed the number of
  stashes left over from the moment conversion started and then never moved, so the only way
  to see any progress was to leave the settings page and come back - and reopening it showed
  nothing left to do at all. The figure is now read from your own database a few times a
  minute, with a bar and a "x of y done", and it is still right after you close and reopen
  the window
- **The Finish button no longer looks switched off while encryption is running.** It was
  drawn as a faint outline for the whole sweep, which on a dark panel is exactly what a dead
  button looks like. It is now the panel's main button, greyed with a reason while stashes
  are still outstanding and plainly clickable the moment they are not

## [1.8.2] - 2026-09-21

### Fixed
- **Encryption can be switched on now.** v1.8.1 made the panel appear, and then it refused
  with "there is nowhere safe on this machine to keep an encryption key" on every machine
  that *does* have somewhere safe - Windows, macOS and any Linux with a keyring service. The
  app looked for this installation's key in memory but only ever put one there when a device
  passphrase had been set, so the one case that was meant to be ordinary was the only one
  that failed. It now keeps that key in the system credential store, creating it on first
  launch, and nothing about your stashes or your account was affected while it did not work
- **The encryption panel stops saying it is checking when it has stopped checking.** If that
  first look-up failed, the panel showed the error and went on reporting "Checking…"
  underneath it for as long as you left the window open, with nothing to click. It now offers
  a Try again button instead
- **Error messages are in German when the app is.** Anything that went wrong below the
  surface reported itself in English, so a German window would suddenly say "There is nowhere
  safe on this machine to keep an encryption key" in the middle of an otherwise translated
  panel. The messages worth translating now are, starting with everything encryption and the
  device passphrase can tell you. A message nobody has translated yet still appears in
  English rather than as a blank or a code, so this improves from here without anything
  breaking in between

## [1.8.1] - 2026-09-20

### Fixed
- **The encryption settings are actually there now.** Everything v1.8.0 added for encrypting
  your synced stashes shipped behind a panel that never appeared, so the whole feature was
  unreachable: no way to turn it on, no recovery code, no device approval. The panel was shown
  only when a field the app deliberately never gives the interface was set, which is to say
  never, on every platform. Update and you will find it under Settings › Cloud Sync once you
  are signed in. Nothing was wrong with the encryption itself and nothing needs redoing - it
  had no way of being started

## [1.8.0] - 2026-09-20

### Added
- **Your synced stashes can now be encrypted before they leave your computer.** Cloud sync
  stored them on the server in readable form: we did not read them, but we could, and the
  privacy policy had to say so. Turn encryption on under Settings › Cloud Sync and your
  stashes, contexts and their descriptions are encrypted on this machine first, under a key
  the server never keeps a copy of. Existing stashes are converted in the background while
  you keep working, and it picks up where it left off if you close the app. Three things are
  worth knowing before you switch it on, and the setting says all three: you get a recovery
  code, and if you lose every installation *and* that code then nobody can get your stashes
  back, us included; an access key for AI tools carries its own copy of the key, so the
  server can read that account while it is serving such a request, and creating no access
  key means it cannot read anything; and this protects what is on the server, not what is on
  your own disk
- **Attachments are encrypted too, including their file names.** A file name is often as
  revealing as the file — `Q3-layoffs-list.xlsx` tells you what it is without opening it — so
  with encryption on, the name, type and the bytes are all encrypted before they leave your
  machine, and the storage path no longer contains the name either. Nothing changes in how
  attachments look or behave in the app. Files you uploaded before turning encryption on stay
  as they were until they are converted, and Stashpad does not claim otherwise
- **Another computer has to be let in before it can read your stashes.** Signing in on a new
  machine gets you your queue, but not the ability to decrypt it until you approve it from a
  machine that already can — you compare a short code shown on both screens, which is what
  stops anyone slipping a machine of their own into your account. If none of your other
  installations is reachable, your recovery code lets the new one in instead. That is the
  ordinary way in when your other laptop is switched off, not an emergency measure, so keep
  the code where you keep your passwords
- **Access keys for AI tools are created in the app once your stashes are encrypted.** Giving
  a tool access means handing it a copy of your key, and only something that already has that
  key can do it — the account page does not, and deliberately never will. So for an encrypted
  account the key is created here instead, and the account page goes on listing and revoking
  them, which is where people look. Revoking a key now takes its copy of your key with it
- **You can put a Stashpad Cloud export back.** Downloading your data has always worked;
  restoring it never did, which made "export your data" a one-way door. The app now reads an
  `export.json` from the account area, decrypts it if your account is encrypted, tells you
  what it found before it commits anything, and puts the records back — from where they sync
  to your other machines as usual. It also writes your whole account out as Markdown, one
  file per context, in the same format the existing per-context export already uses
- **A machine with no system keychain can now protect Stashpad with a passphrase.** Some Linux
  setups - a server you reach over SSH, a minimal desktop with no keyring service - have nowhere
  safe to keep a secret, and until now Stashpad put the sign-in token there anyway, scrambled
  with a key anyone reading the folder could work out. On those machines Stashpad now asks once:
  set a passphrase, or work locally without one. With a passphrase, your sign-in token and AI
  provider key are protected by it. Without one, nothing is written to disk and the app keeps
  working offline, which it does in full. You can tick "remember the passphrase on this machine"
  to skip the prompt at startup - it says plainly that this leaves the key recoverable by anyone
  who can read your user account, and you can turn it off again under Settings › General.
  Forgetting the passphrase costs you nothing but a re-entry: your stashes are untouched.
  Windows, macOS and any desktop Linux with a keyring service never see this - they use the
  system store and are not prompted

### Security
- **Your sign-in token and AI provider key now go into the system credential store, as they
  were always meant to.** Stashpad asked for Windows Credential Manager, the macOS Keychain or
  the Linux Secret Service, but the library providing them was pulled in without naming any of
  them - so every build quietly used a stand-in that keeps nothing, every read came back empty,
  and both secrets always took the fallback path instead: a file in your Stashpad folder,
  scrambled with a key made from your computer name, the folder's own path and a word written
  in the source code. Anyone who could read that file could work the key out. The real
  credential store is now built in and checked at startup, and the first launch after this
  update moves both secrets into it and clears them from the file. Nothing to do by hand, and
  you stay signed in
- **A failure to reach the credential store no longer downgrades a secret behind your back.**
  If the store was momentarily locked or refused a prompt, Stashpad wrote the weaker file copy
  instead and said nothing, so a passing hiccup permanently lowered how a secret was protected.
  It now treats that as the error it is and leaves the secret in memory for the session rather
  than writing a weaker copy. Machines with no credential store at all - a headless Linux box
  with no keyring service - still use the encrypted file, which is what they have always done

### Removed
- Dropped a long-retired scrambling format that Stashpad fell back to whenever a stored secret
  failed to decrypt. Because it triggered on any failure and its key was a fixed word in the
  source, a damaged or tampered value came back as whatever that produced and was then used as
  though it were the secret. A value in that old format is still read once, during the move into
  the credential store, so nothing is lost

## [1.7.0] - 2026-09-18

### Added
- **Stashpad installs on ARM machines running Linux or Windows now.** Every release carried one
  Linux package set and one Windows installer, both for Intel and AMD processors, and only macOS
  shipped for two architectures - so an ARM Ubuntu machine or a Snapdragon Windows laptop had
  nothing to install at all. Releases now carry arm64 Linux packages and an arm64 Windows
  installer beside the existing ones; pick the file with `arm64` or `aarch64` in its name.
  Machines already running Stashpad are unaffected and keep updating to the build they were
  installed from

### Fixed
- **The last English leftovers in a German app are translated.** The Resize Images switch was the
  visible one: its label, its explanation and the warning shown once you turn it off sat in the
  middle of a list where everything above and below had switched over. Nine more places were
  written straight into the screen the same way and never reached the translations - the
  Subscription heading and its status line under Cloud Sync, the Days unit beside the
  auto-delete field, the CORS hint appended when an AI connection test fails, the attachment
  count in the import summary, the title of the file picker for attachments, and three labels
  only a screen reader reads out. The plan names Pro, Enterprise and Free stay as they are
- **The import conflict dialog and the editor's Clear button speak German too.** Twelve
  translations were missing rather than hardcoded, which shows up as the same thing and is
  easier to miss: the app quietly falls back to the English text, so the conflict dialog you
  get when an imported context disagrees with your current one was English throughout, as were
  the Clear button and its confirmation. Both languages now carry the same set of keys
- **The German app says du throughout.** Sixteen strings had been written in the formal Sie
  while everything around them used du, so the tone changed as you moved between screens - the
  quit prompt, the paste dialog, the error screen, the Apple Intelligence note and most of the
  settings descriptions among them

## [1.6.11] - 2026-09-17

### Fixed
- **A sync arriving while Stashpad is in the background no longer leaves the window wedged.** If
  you also run Stashpad on another machine, its syncs redraw your queue while you are off in
  another application - and a window that is hidden or completely covered is one Chromium has
  stopped drawing frames for. Everything that clears an element away waits on a frame: a fading
  panel ends when its animation reports finished, a card sliding into its new position ticks once
  per frame, a dialog unmounts from inside one. Redrawing the queue then starts animations that
  never end, so nothing is taken back down and the layout is left part way through a move. You
  came back to a window that looked normal and ignored every click, with a reload the only way
  out. A refresh that arrives while the window is off screen now waits until it is back, which is
  the first moment anyone could have seen it anyway
- **Import, export and the confirmation prompts can no longer wedge the window either.** They
  were the last dialogs built on a library that takes its panel back down from inside an
  animation frame, so a close that landed while the window was not being drawn left an
  invisible sheet over the app that swallowed every click. Import and export are the two that
  could arrange this unaided: both hand the screen to the system file picker partway through,
  which is the moment the window stops being drawn. All of them now close outright rather than
  waiting to be animated away. Escape, clicking outside, and tabbing within the panel work as
  before, and closing one now returns you to whatever you were on when it opened

## [1.6.10] - 2026-09-06

### Fixed
- **Leaving Stashpad for another window no longer leaves Ctrl stuck in the context switcher.**
  Holding Ctrl and tapping P cycles through your contexts, and letting Ctrl go picks the one you
  landed on - but Windows never tells a window that has lost focus a key came back up. Alt-tabbing
  away mid-cycle left the app believing Ctrl was still held: the switcher stayed on screen eating
  arrows and Enter, and the next time you released Ctrl for something else entirely, a paste or a
  select-all, it quietly moved you to whichever context happened to be highlighted. Losing focus
  now cancels the pending pick, the way Windows cancels its own Alt+Tab when something takes the
  foreground. A switcher you opened by hand from the header is left where it is
- **A rebound switch-context shortcut no longer answers to Ctrl as well.** Whatever you had bound,
  the app still checked for Ctrl, so an Alt+P binding opened the switcher on Ctrl+P too

## [1.6.9] - 2026-09-04

### Fixed
- **Two attachments with the same name are both kept now.** Adding a second `image.png` to a stash
  quietly replaced the first one's file: both entries stayed in the list but pointed at the same
  file on disk, so one of them showed the wrong size and opened the wrong picture, and removing
  either took out both. Files that share a name get a `(1)` suffix on disk while the list goes on
  showing the name you gave them
- **Cloud sync stops getting stuck on an attachment it can never upload.** The same collision was
  what wedged it: the surviving file no longer matched the size recorded for it, the server
  refused the upload on that basis, and every retry failed the same way, with the panel red and
  no way out short of deleting the attachment. The size is now read from the file at upload time
  and corrected, so an install sitting on "Attachments could not be uploaded" clears itself on the
  next sync with nothing for you to do. When an upload does keep failing, the panel names the file
  and says when it will be tried again, instead of quoting the server's reply
- **A stash added at the top of the queue now arrives at the top on your other devices.** Order
  and content sync on separate channels, so that moving a stash cannot overwrite text edited
  elsewhere - but a newly created stash only ever announced its content. Its place in the queue
  was never sent at all, and every other device fell back to appending it to the bottom, whichever
  end you had stashed it at. Creating a stash, and completing one, which sends it to the other end,
  now carry the position with them. Stashes that already exist keep the order each device has for
  them until you move one
- **The editor's Code button makes a real code block out of several lines.** It wrapped whatever
  you had selected in single backticks, which across line breaks is one inline span rather than a
  block - and a blank line inside it ended the span and left the backticks showing. A selection
  spanning lines now gets a fenced ``` block, with the fence lengthened if the code contains one
  of its own; a selection within one line still gets inline backticks. The same applies to Ctrl+E
- **The other toolbar buttons stop producing markdown that does not render.** Selecting a line
  usually takes its line break with it, and Bold, Italic, Code and Link put their closing marker
  after that break, where it showed up as stray characters instead of formatting. Emphasis also
  cannot cross a blank line, so bolding a selection covering two paragraphs formatted neither -
  each paragraph is now marked up on its own. Numbered lists count 1, 2, 3 rather than repeating
  "1.", and can be switched back off afterwards, which a list that had been renumbered could not
  be. Bullets and headings skip blank lines instead of leaving an empty item behind

## [1.6.8] - 2026-08-26

### Fixed
- **The paste-as-attachment threshold sticks now, and reads as a size.** Whatever you typed came
  back as 8 after a restart: the editor had been measuring pastes in bytes for a while, but the
  backend still treated the field as a line count and reset anything over 1000 while loading it.
  The number reached disk intact and was only wiped on the way back in, which is why it looked
  like a save that silently failed. Both halves now agree on bytes, a value that is merely too
  large is trimmed rather than thrown away, and 0 still means "ask me on every paste". The field
  shows a readable size such as "4.9 KB" at rest and the exact byte figure while you are editing
  it. Existing installs keep whatever is in their settings — most will be sitting at 8 and need
  one visit to Settings, rather than being migrated on a guess about what the stored number meant

## [1.6.7] - 2026-08-23

### Fixed
- **Closing the cloud sync dialog no longer freezes the window.** The window kept looking normal
  and ignored every click, recoverable only by reloading it. The dialog waited for its closing
  animation before unmounting, and a window that is not painting frames never gets there — so the
  closed dialog stayed in place with an invisible backdrop over everything. This is the one dialog
  that hands the foreground to another application the moment it opens, since it launches the
  browser to authorise, which is why it was the one that hit it
- **Your machine stays one machine in the account's installation list.** The device identity lived
  in the webview's storage, which is lost on any profile reset and was never shared between a
  development build and an installed one. Each loss minted a fresh identity, so a single computer
  piled up as one entry per identity, all labelled with the same hostname. It now lives in a file
  beside the rest of the app data, and whatever the webview still holds is carried over, so
  existing installations keep the identity the server already knows them by
- **A desktop login no longer expires after a day.** The replacement session token the server
  hands back on each sync was being discarded instead of stored

## [1.6.6] - 2026-08-22

### Fixed
- **The blurred desktop no longer shows through after a theme change.** Switching theme left a
  band of the window showing a blurred image of whatever was behind it. The window was created
  with a translucent backdrop regardless of the Visual Effects setting while the app separately
  made the window surface clear, so any region the app had not yet painted showed the desktop.
  The window is now only left clear when translucency is actually switched on, and a theme change
  re-syncs the background, the effects and the layout together
- **Signing back in actually resumes syncing.** After a "session expired", signing in again left
  the panel still offering to log in and nothing syncing until the app was restarted. The re-login
  path only acted on a change in whether syncing *should* happen, and an expired session looks
  exactly like an enabled one — so nothing fired, and the stale error stood until the
  fifteen-minute fallback came round. A new token is now treated as an event in its own right,
  which also replaces the connection still holding credentials the server has stopped accepting
- **Signing in again no longer makes the next sync re-send everything.** Refreshing the
  subscription overwrote the whole cloud configuration with the account response, which has never
  carried the sync cursor — and a device with no cursor pushes its entire dataset on the next sync
- Cloud storage usage was only fetched when the settings panel opened, so signing in from an
  already-open panel left the storage block blank until you closed and reopened it

## [1.6.5] - 2026-08-21

### Added
- **The queue filter can find the stashes carrying files.** Alongside the tag chips there are now
  chips for "any attachment" and "no attachments", plus one per kind — images, videos, text and
  code, other files. Chips only appear for kinds something actually has, and combining them with
  tags narrows by both: `#bug` plus Images means tagged `#bug` *and* carrying an image
- **The markdown toolbar has keyboard shortcuts**, so formatting no longer means leaving the
  keyboard mid-sentence: `Mod+B` bold, `Mod+I` italic, `Mod+K` link, `Mod+E` inline code,
  `Mod+Alt+3` heading, `Mod+Shift+8` bullet list and `Mod+Shift+7` ordered list, where Mod is Cmd
  on macOS and Ctrl elsewhere. The tooltips name each one with the platform's own glyphs. AltGr
  combinations on European layouts are left alone, so AltGr+E still types a euro sign

### Fixed
- **Cloud sync no longer churns, and a dead sync no longer shows a green tick.** The settings
  panel shifted and the header icon strobed every couple of seconds while nothing actually
  synced: a per-cycle upload budget was being spent on attachments that were already uploaded, so
  the same backlog was deferred and retried forever, and a sync whose credentials had been
  rejected ran to completion and overwrote its own error with success. Measured on the running
  app, that is 31 layout shifts in 40 seconds before and none after, and one sync at startup
  instead of a permanent cycle. The panel is also laid out so sync activity cannot reflow it, and
  a fast sync no longer flashes a spinner at all
- **A theme change no longer splits the window.** Switching theme left the settings panel across
  the top and a solid dark block filling the rest, because the page itself painted nothing behind
  the app and the raw window backdrop showed through. The page now paints its own background
  unless translucency is on, the effects are only re-applied when visual effects are actually
  enabled, and "System" resolves against the desktop instead of assuming dark. A light theme on a
  dark desktop also stopped leaving tag and AI badges dark against a light panel

### Changed
- **Cloud Sync says that it is in closed beta.** People outside the beta were offered an "Enable
  Cloud Sync" button leading to a device-link flow they cannot complete; there is now a notice
  pointing at the waitlist beside it
- The license notice in each source file said "version 3, or any later version" while the SPDX tag
  beside it said `AGPL-3.0-only`. The prose now matches the tag; `LICENSE` is unchanged

## [1.6.4] - 2026-08-21

### Added
- **Stashpad checks for its own updates now, and the "Check for Updates" button works.** The
  button had never done anything: the update permission was missing, so the check was rejected
  before it started and the rejection was swallowed. Around that fix the rest of the feature is
  built — a check 20 seconds after launch and every 48 hours after that, driven by a stored
  timestamp so sleep and background throttling cannot defeat it, and a failed check does not cost
  you 48 hours. Automatic checks are passive: they light up an indicator in the header and never
  interrupt with a dialog. "Remind me in 7 days" and "Skip this version" are separate choices,
  both reversible from Settings. Release notes are rendered as markdown in the popover and in
  Settings, which is why they are worth writing
- Installs that another program owns are now recognised and left alone. A build from the Mac App
  Store, the Microsoft Store, winget or a package manager is told how to update rather than
  offered a button — overwriting a bundle another installer owns breaks it rather than updating it

### Fixed
- **Four settings were silently discarded on every save.** Image resizing, interface scale and the
  video volume and mute state existed only in the frontend, so the backend dropped them each time
  the settings file was written

## [1.6.3] - 2026-08-21

### Fixed
- **The settings page no longer freezes a few hundred milliseconds after opening.** The
  storage-usage bar was missing quotes around two Tailwind class names, so both branches of it
  threw as soon as the usage figure arrived. With nothing catching the error the whole view
  stopped updating while handlers kept firing, which is why it read as a frozen window rather than
  an error. The quotes are the fix; the reason it survived two releases unreported is that nothing
  was watching, so there is now an error boundary around the view offering retry and reload, and
  uncaught errors are written to the app log — a release build discards the webview console, so
  previously they left no trace on disk at all
- **Typing in the settings panel no longer wedges the app.** Five text fields saved on every
  keystroke, and each save rewrote the whole settings file and could reach the OS credential
  store. Ten characters meant ten concurrent writes, until nothing in the app could answer at all.
  Those five now wait until you pause; switches and pickers still save immediately, and a pending
  save is flushed if you leave the panel mid-word
- **Pasting a large image no longer freezes the window.** The bytes were converted one element at
  a time in the webview before being sent to be written; they now go across as-is
- **One bad character in a server error no longer takes the app down with it.** Two error paths
  cut the response at a fixed byte offset, which crashes whenever that offset lands inside a
  multi-byte character — an umlaut in a proxy page, an emoji in a validation message. A crashing
  command never answers, so the sync that called it stayed "in progress" and refused every later
  sync for the rest of the session. Related: a single crash used to poison the shared locks for
  the life of the process, so everything after it failed too
- **A slow disk or credential store no longer freezes everything.** Settings were saved on every
  successful sync, and each save wrote both secrets to the OS credential store and read them back
  to verify — so merely typing a stash drove credential traffic until the app ran out of workers.
  Secrets are now written only when they change and verified once per run, and the settings file
  is written and renamed into place rather than truncated, which could lose the cloud
  configuration and the sync cursor. Attachment reads and writes, archive packing, import file
  copies and file previews all moved off the interface thread as well
- **A sync that pulled new stashes down but failed an upload left those stashes invisible** until
  something else happened to reload the list
- **Deleting the last failing attachment no longer pins sync to "error" forever**, with nothing
  left to retry that could clear it
- Closing the window no longer occasionally leaves the process running

### Added
- The link-code exchange identifies this installation, so the account page can revoke one
  connected installation rather than all of them. Older versions keep working

## [1.6.2] - 2026-08-20

### Fixed
- **Manual stash order syncs between devices now** — position was in no payload, no server record
  and no migration, so a reorder never left the machine that made it
- **A reorder can no longer destroy an edit made on another device.** Reordering stamped every
  stash it touched as changed and pushed each one as a whole record, and conflicts are resolved
  per record: edit a stash's text on one device, reorder on another before the first has synced,
  and the reorder — carrying the old text under a newer timestamp — won the whole row. Order now
  travels on its own, so it can no longer overwrite anything, and two devices that compute the
  same position independently now agree on the resulting order

## [1.6.1] - 2026-08-20

### Fixed
- no more freezing while another device is syncing, or during import and export
- import and export moved off the UI thread entirely, so large archives no longer lock the window
- export is no longer greyed out for contexts whose stashes are all completed
- large pastes and file previews no longer stall the app

### Added
- sync state is now visible in the header, not just in Settings
- Settings shows how much cloud storage the account is using

### Removed
- removed the attachment re-upload button, which fixed a problem that no longer occurs

## [1.6.0] - 2026-08-20

### Added
- **Attachments that never reached the cloud can be recovered.** Files added before the storage
  endpoint was fixed were never uploaded, and the server cannot help — it never received those
  bytes — so a "Re-upload attachments" action in the cloud settings does it from a machine that
  still holds them. It also re-links files that lost their database row and had become invisible
  to both the app and sync; only files whose stash still exists are adopted, rather than guessed at

### Fixed
- **A stalled transfer no longer holds up all syncing.** None of the HTTP calls had a timeout, so
  one unreachable host wedged stashes and contexts along with it until the operating system gave
  up. There is now a 30 second budget for ordinary calls and 5 minutes for file transfers, both
  giving up on an unreachable host in 10 seconds
- **A failed download is no longer permanent for the session.** It was never retried until the app
  restarted or you clicked the chip; failures now back off and retry on their own, while clicking
  still skips the wait. Failed uploads had the opposite problem — they were re-read and re-sent in
  full on every single sync, forever
- **Downloads cannot leave a half-written file behind.** They are written aside and moved into
  place, so a crash or a full disk no longer leaves a truncated file that every later check reads
  as a complete download
- **Attachments of deleted stashes stopped being uploaded over and over.** Three files never
  uploaded while sixteen others did; what they had in common was belonging to stashes that had
  been deleted, and nothing marks such a file done, so every sync retried all of them
- **An attachment upload that fails now says so.** Failures were caught, written to a console
  nobody has open, and discarded, so sync reported success and there was no way to notice short of
  querying the database by hand. That silence is why the underlying upload bug went unnoticed
- **The completed-stash cleanup settings do something now.** "On close" deleted the rows but left
  the files on disk, and "after N days" was not implemented at all — it could be selected and had
  no effect whatsoever

### Changed
- Deleting or creating a stash no longer freezes the interface about two seconds later. The
  database work in the sync path ran on the thread the window is drawn on, and a sync ran several
  of those in a row across the whole table

## [1.5.1] - 2026-08-19

### Fixed
- **Attachments no longer vanish from their stash a couple of seconds after being added.** Three
  faults compounded: the server withholds a file until its bytes are confirmed, so a sync moments
  after adding one returned that stash with no attachments; the client adopted that empty list
  wholesale; and writing the stash back deleted the existing row first, taking its attachments
  with it. The file was therefore destroyed before it could ever be uploaded, which is why not a
  single attachment had ever been stored. Fixed at each layer, so no single one has to hold —
  attachments now only ever arrive through a merge, and disappear only when you remove them

### Changed
- **A sync sends only what changed.** Every sync uploaded all 453 stashes and 18 contexts
  regardless, and since a sync runs on every local write, a one-character edit cost several
  hundred database round-trips on the server. Records are now tracked through a claimed /
  in-flight / acknowledged handshake, so an edit made while a push is in the air stays queued
  instead of being acknowledged away and lost. The first sync after upgrading is still a full push
- Sync stopped loading the whole stash list three times per cycle and making a round-trip per
  attachment, including for the ones with nothing to upload

## [1.4.1] - 2026-08-19

### Fixed
- **Auto-update can actually verify an update now.** v1.4.0 built and signed correctly, but the
  update manifest was never assembled, so neither it nor the signatures were published — leaving
  installed apps with nothing to check an update against and the whole signing setup inert
- The build was failing on a comment key in the Tauri configuration, which is validated against a
  schema that does not allow one

### Changed
- Release notes are generated from the commits since the previous tag instead of being a fixed
  sentence, with a compare link, a note on which macOS download matches which chip, and the
  quarantine workaround — the last shown only while the macOS builds are unsigned

## [1.4.0] - 2026-08-19

### Added
- **An attachment still downloading is shown as such, and opening one jumps it to the front of the
  queue.** Files arriving from another device used to be indistinguishable from broken ones.
  Pending attachments now render as a dashed stub with a cloud icon, the filename and the size —
  the only things known before the bytes arrive — and a failed download says so and can be
  retried by clicking. Downloads moved out of the sync cycle into a background queue, so a large
  backlog can no longer stall a sync, and the file you actually opened is fetched ahead of the
  backlog you did not ask for and opens the moment it lands

### Fixed
- **Attachments propagate between devices.** Stashes synced instantly and attachments never
  arrived. Confirming an upload published the file but did not touch the timestamp that
  conflict resolution compares, so the receiving device judged the stash unchanged and never
  learned the attachment existed. Nothing woke the other device either, until its fifteen-minute
  fallback poll came round
- The updater signing key generated for v1.4.0 could not sign anything: generating one with an
  empty password produces a key that is still encrypted, and every attempt to use it failed.
  Caught by signing a throwaway file rather than by the release build

### Changed
- Update signatures are configured, so installed apps can verify an update rather than the
  configuration still carrying its placeholder. Apple code signing is wired up but stays off — it
  needs a paid Apple Developer Program membership — and the README now documents the "app is
  damaged and cannot be opened" workaround and which download matches which chip

## [1.3.0] - 2026-08-19

### Fixed
- **Cloud sync propagates between devices.** Linking an account worked and data never arrived, for
  four independent reasons, each enough on its own. An edit re-sent the timestamp the server
  already held, so the server judged it not newer and discarded every edit, completion and context
  move — only brand-new stashes and deletions carried a fresh timestamp, which is why the first
  stash appeared on the other device and nothing after it ever did. Signing in during a session
  never started syncing until the next restart. A device linked by code never learned it was
  entitled to sync, and silently never synced — no error, no status change, still showing as
  signed in. And almost nothing scheduled a sync in the first place: editing, completing,
  deleting, reordering, moving between contexts and attaching a file to an existing stash all
  waited on the fifteen-minute fallback poll

## [1.2.8] - 2026-06-14

### Changed
- Groundwork for the Rust backend and the shared dialog components the following releases build on

## [1.2.7] - 2026-06-14

### Fixed
- **Two devices stopped disagreeing about what is current.** Timestamps were compared in different
  units on either side of the exchange, merges dropped records, and a deletion on one device did
  not stay deleted on the other — it needs to travel as a marker rather than as an absence

## [1.2.6] - 2026-04-08

### Fixed
- Modification times are stored and compared as Unix timestamps throughout, so sync compares like
  with like. Attachment records missing a field no longer fail to load

## [1.2.5] - 2026-04-08

### Added
- **The account page lists the devices connected to it**, rather than an account being an opaque
  thing you either are or are not signed in to
- **Ordered lists in the editor**, and the list and quote buttons now toggle: pressing one on a
  line that already has that prefix removes it instead of adding a second
- **The editor expands to fill the window** and collapses back
- Hex colour codes in markdown render as a colour swatch

### Fixed
- Pasted text is kept as a `.txt` attachment rather than the extension being guessed from content

## [1.2.4] - 2026-03-14

### Added
- **A "Check for Updates" button in Settings**, and a "Check for Updates…" item in the macOS app
  menu after "About". A manual check says so when there is no update rather than doing nothing
  visible, and its messages are translated

## [1.2.3] - 2026-03-13

### Added
- **The completed section of the queue collapses**, and expands on its own when you complete
  something
- **Cloud attachment sync**, so files travel with their stashes rather than staying on the device
  that created them
- Signing in returns you to the app directly instead of leaving you to find your way back
- The AI now answers in the language you wrote in

### Fixed
- **The cloud endpoint moved to `api.stashpad.org`**, and a configuration still pointing at the
  old one is repaired on start rather than silently failing
- Stash cards, markdown tables and the queue handle content that overflows them, and the editor and
  stash cards keep a minimum height instead of collapsing to a sliver
- Account links now point at the portal rather than at a page that is not there

## [1.2.1] - 2026-03-09

### Fixed
- **The editor grows with what you type**, and a stash card keeps its height while being edited
  instead of the queue jumping under the cursor
- Headings render at distinguishable sizes in markdown content
- Cloud sync is available to enterprise-owned accounts, not only to direct subscribers

## [1.2.0] - 2026-03-07

### Changed
- Version bump only; no user-facing changes since 1.1.5

## [1.1.5] - 2026-03-07

### Added
- **Cloud sync**, with a dedicated sign-in flow. Tokens are held by the backend in the operating
  system's credential store rather than anywhere the webview can reach, and the API calls are made
  there too
- Inline tag styling in stash content

## [1.1.4] - 2026-03-06

The first published release. Stashpad is a local-first scratchpad: a queue of stashes, grouped
into contexts, that switch with what you are working on.

### Added
- **Stashes and contexts.** Create, edit, complete, delete and move stashes; reorder them by
  dragging, or send one straight to the top or bottom. Contexts group them, switch by fuzzy search
  from the switcher, can be created from the switcher itself, and can switch automatically from
  the active window — by plain match, case-sensitive match or regular expression
- **Markdown, syntax highlighting and tags** in stash content, with tag suggestions as you type
- **File attachments.** Drag files in, paste them, or paste long text to have it stored as a file;
  images are resized on the way in, and attachments have previews and can be dragged back out to
  other applications
- **AI assistance** for enhancing a stash, with configurable system prompts, an LM Studio preset,
  and Apple Intelligence on supported Macs
- **Import and export** of the whole store as an archive
- **Automatic cleanup** of completed stashes, on close or after a set number of days
- Light and dark themes, launch at startup, window shadows, translations, and fireworks when you
  finish a queue

### Changed
- Data is stored in a local SQLite database
