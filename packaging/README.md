# Tells

Tells is a menu bar app that underlines phrases that read like AI-written
text, in whatever app you're typing or reading in: text fields, Slack,
Chrome, Keynote and PowerPoint decks, Google Docs. Hover an underline to see
why it was flagged.

Everything runs on this Mac. Text is checked locally against the rules and
the model in the app; nothing is sent over the network and nothing is stored.

## Install

1. Open the disk image and drag **Tells** onto **Applications**.
2. Open Tells from Applications (not from the disk image). Its icon appears
   in the menu bar.
3. Grant the permissions below when asked.
4. Optional: Tells **Settings…** > General > Chrome extension > **Set Up…**

On first launch Tells copies its models to
`~/Library/Application Support/Tells/models` and sets itself up for Chrome.
The app is signed and notarized by Apple, so it opens with a double-click.

## Permissions

- **Accessibility** (required): lets Tells read the text on screen and its
  position. System Settings > Privacy & Security > Accessibility > Tells on.
- **Screen Recording**: for apps that don't expose their text (Google Docs,
  slide images). Turn Tells on under Screen Recording, then quit and reopen
  Tells.
- **Automation**: the first time you open a Keynote deck, macOS asks
  whether Tells may control Keynote. Allow it so Tells can score the whole
  deck, not just the slide on screen.

## Chrome extension

The extension draws underlines inside web pages. **Set Up Chrome
Extension…** in the Tells menu shows its folder in Finder and opens
`chrome://extensions`. There, turn on **Developer mode**, click **Load
unpacked** and choose that folder
(`~/Library/Application Support/Tells/chrome-extension`). Once it's
connected, the menu item reads "Chrome Extension Connected".

On a company-managed Chrome, Developer mode or unpacked extensions may be
blocked by policy. Tells still works in Chrome without the extension, by
drawing its own underlines over the page.

## Models

Pick the model from the Tells menu (Models). Each model version is its own
folder under `~/Library/Application Support/Tells/models`. Tells only adds
versions that aren't there yet; it never overwrites or deletes one.

## Updating

Quit Tells, drag the new Tells onto Applications (replace), and open it.
New model versions are added and the ones you have are kept. If you never
changed the model, Tells moves to the new default; a version you picked
yourself stays picked. Your rules stay as they are. After an update, click the reload button
on Tells in `chrome://extensions`.

## Uninstall

In Terminal:

    bash /Volumes/Tells/uninstall.sh

It quits Tells and removes the app, its Chrome setup and the extension
folder, and asks before deleting your models and settings (`--all` deletes
everything without asking). Then remove the extension in
`chrome://extensions` and Tells from the Accessibility and Screen Recording
lists.
