# Changelog

What changed in each release of FilesCtrl for Linux, newest first. Every release on the [Releases page](https://github.com/VoidedKN0X/FilesCtrl-Linux/releases) has the same notes, with the download and its SHA-256.

This file follows the release list in the app's AppStream metadata (`data/com.vknxworks.FilesCtrl.metainfo.xml`), which is what GNOME Software shows.

## v1.0.41 (2027-01-02)

**Fixed**

- With the phone on its side and the keyboard open there is only a low strip left for the app. The field you type in now stays in sight there in more cases, also with very large text
- A newer library for the connection with the phone's keyring, where the app keeps its keys

Tested on a PC with the phone's system and made-up files: files renamed, copied, packed as ZIP and deleted; an SFTP server added; 400 starts with and without a PIN. On a Fairphone 6: the update from 1.0.40 with a PIN, a wrong and the right PIN, five starts while locked. Not tried: real network drives.

## v1.0.40 (2027-01-01)

**An address as you have it.** When you add a server you can paste its whole address, for example "sftp://alex@nas:2222/home/alex", "smb://nas/photos" or "\\nas\photos". FilesCtrl puts the name, port, folder and user name in their own fields as soon as you leave the address field, so you can look at them before saving. What you had already filled in stays. Before, that only worked for WebDAV. From an address that belongs to another kind of server only the name is used.

**Messages at the bottom are readable with large text.** With the text twice as large, a long message lost its first and last words behind its round ends. In German, French and Dutch, long words in messages are split where they should be.

Seen on a PC with the phone's system: an SFTP and a WebDAV address typed into the form and taken apart, and a web address in the form for another kind (the other kinds only in an automatic test); the longest messages in German and French on a screen of 360 points, in normal and double text; 17 pages in German and French on that screen; 400 starts, half of them on one processor core and half of them with the app lock on. On a Fairphone 6: the update from the version before with a PIN, a wrong and the right PIN, and five locked starts. Not seen on the phone itself: the form with a pasted address.

## v1.0.39 (2027-01-01)

**Adding a server.** A port over 65535 and a time limit under 2 or over 120 seconds are marked in red and can't be saved; before, they were changed without a word. Left empty, the field stands for the usual value. When you choose a jump host, the sheet now shows why a server isn't offered; that sentence sat below its edge. With large text the titles beside the SSH key and the NFS version are no longer squeezed into single letters.

**No hidden leftovers after "keep both".** When copying a folder was cut off and you copied it again and chose to keep both, hidden half files of the first copy stayed behind. They are now removed, except those another copy is still writing.

**Easier to compare a certificate.** Its fingerprint is shown in groups of four, and a line no longer ends in the middle of one.

**Smaller things.** In German, French and Dutch the numbers in the details of a photo have a comma. In French the size in bytes is split with spaces, not with points.

**Settings saved for the first time are always kept.** Rarely, a file that was read at the very moment it was first saved counted as unreadable until the next start. That was found in a test, never seen in the app.

Seen on a PC with the phone's system: the page for a server with wrong, right and empty numbers; all its fields for SMB, SFTP, FTP, WebDAV and NFS saved and opened again; a jump host chosen, kept and taken away; 17 pages in German and French on a screen of 360 points, also with larger text; starting with the app lock's file cut short, missing and damaged: FilesCtrl stayed locked; the leftovers in an automatic test with folders that were copied before; 400 starts, half of them on one processor core and half of them with the app lock on. On a Fairphone 6: the update from the version before with a PIN, a wrong and the right PIN, and five locked starts. Not seen on the phone itself: the page for a server.

## v1.0.38 (2026-12-31)

**A file has its name only once it is whole.** When FilesCtrl was closed, or the phone went off, in the middle of a copy, a move, packing or unpacking, half a file was left that looked like the real one. All versions up to 1.0.37 had this. Now FilesCtrl writes under a hidden name first and gives the real name at the end; what a job cut off in the middle leaves behind is hidden and goes away with the next job in that folder. In a move the original was, and is, only deleted once the new file is whole. FilesCtrl can't tell which older files are such halves: if a copy was cut off once, compare the sizes.

**Saving a text keeps the old one until the new one is whole.** The text editor and "Edit with" wrote straight into the file, so being cut off at that moment could cost the text. On this phone, a file that has several names or lies in a folder you can't write in is still written directly.

**A file that turns up during a copy isn't overwritten.** The new one then gets a number and the job says so. A folder that the job has just made itself on a server is only checked for its own names.

Unpacking many small files to a network place can take longer than before: 500 small files took 48 seconds instead of 32 on a test server that needs 0.03 seconds for each answer. Copying the same files took as long as before.

A server that refuses hidden names, or renaming, gets its files the old way, straight under their names.

Seen on a PC with the phone's system, with made-up files: a copy, a folder, a move, packing and unpacking of 900 MB each stopped halfway and done again, with the sums compared; a full disk; a WebDAV server, also one that refuses hidden names and one that refuses renaming; a text saved with its permissions kept. Every page in German and French on a screen of 360 points; at rest at most 10 ms of processor time in 30 seconds. On a Fairphone 6: the update from 1.0.37 with a PIN, a wrong and the right PIN, five starts, a copy ended halfway and done again, and an archive unpacked. Only tried with test code: servers that break off, store a file short, or take capital and small letters for the same. Not tried: a real power cut, and real SMB, SFTP and NFS servers with this version.

## v1.0.37 (2026-12-31)

**Fixed:** **Small pictures of videos come again.** On the Fairphone 6, a folder with a video of for example 640x352, 640x480 or 1920x800 showed no small picture for any of its videos, because the phone's video decoder can't take a jump at such sizes. The small pictures are now made without that decoder. After a window to save a file, the app could now and then close by itself; that is fixed. Tested on a Fairphone 6 with made-up videos (also 4K): all small pictures come; the update from 1.0.36 with a PIN, a wrong and the right PIN. On a PC with the phone's system: 400 starts with and without a PIN.

## v1.0.36 (2026-12-30)

**Fixed: servers and the vault wait for the keyring's password.** When the phone asks for the keyring's password and you take longer than about 15 seconds to type it, the page now loads by itself afterwards. Before, it said that the password couldn't be read. "Try again" asks for the keyring's password once more, and FilesCtrl's window no longer stands still while that question is open.

**Fixed: a saved server password stays.** Changing only a server's name while the keyring is shut could save the server without its password.

**Fixed: "Forgot PIN?" asks the keyring first.** When the keyring stayed shut, your network locations and bookmarks were already gone although the app lock stayed on. Now nothing is erased until the keyring is open.

**Better: music from a slow server.** When a song stops because the server sends nothing, the player shows a turning circle until it goes on.

**Better: large text.** Long titles of groups go over two lines, sheets are no wider than the screen, hints in text fields fit, and the text on the PIN page keeps clear of the edges.

Tested on a Fairphone 6: updating over 1.0.35 with an app PIN, a wrong and a right PIN, five starts from the lock page, and large text. Not tried: turning the phone itself, a real finger on the screen, and servers on the internet.

## v1.0.35 (2026-12-30)

**Better:** with two folders side by side, the one you worked in is the one you see when you turn the phone upright. Before, it was always the left one.

**Fixed:** a PIN typed while the phone asks for the keyring's password now says "Waiting for the keyring", and FilesCtrl opens by itself after the answer.

**Better with large text:** the name of the storage goes on in a second line instead of being cut off.

Checked on a PC with the phone's system and made-up data: the keyring's password asked and answered late, also with a PIN typed in the meantime; the pages in German with large text and long names; 400 starts one after another, half of them with the app lock on and half on one processor core. On a Fairphone 6: updated from the last version with an app PIN, a wrong and the right PIN, five starts. Not tried: a real finger on the screen.

## v1.0.34 (2026-12-30)

With the phone on its side, the page for your PIN goes back to its top after a wrong PIN, so you see "Wrong PIN" or how long to wait. Before, that text stayed out of sight when you had scrolled down to the lower digits. In dark mode the menu of a selection can be read again: its words were nearly as light as the menu itself. The turning circle that shows FilesCtrl is busy is visible again. Checked on a Fairphone 6 with made-up data and a test build of the same code: updated from 1.0.33 with a PIN, a wrong PIN refused, PIN changed, after a restart the old one is refused and the new one opens. On a PC with the phone's system: the lock page on its side at two text sizes with wrong PINs, the wait and the right PIN, the menu in light and dark, the circle, and 100 starts with and without a PIN. Not tried: turning the phone itself, a real finger.

## v1.0.33 (2026-12-30)

**Fixed:** a damaged JPEG XL picture, or a drawing made for it, could keep the phone's picture reader running and a processor core busy until you closed FilesCtrl. It happened as soon as such a file was in the list with a picture's name, such as photo.jpg. Every picture is checked before a reader starts now, on the phone, on servers and in archives and vaults. FilesCtrl doesn't show JPEG XL pictures at all any more and says so when you open one.

**Fixed:** at a large text size the page of a network location and the page where another app picks a file fit the screen. Before, they were wider than the screen.

**Better:** long titles, such as the German "Netzwerk hinzufügen", go on to a second line and are whole at a large text size.

**Better:** the lock page stays still while you type your PIN with a keyboard, also with the phone on its side, and "Wrong PIN" stays in sight. When you close the question for the phone's password after "Forgot PIN?", FilesCtrl says that nothing was deleted. After too many wrong PINs the keys stay off until the wait is over, also when you close that question.

Checked on a PC with the phone's system: damaged JPEG XL files and a drawing in a folder and in a zip archive, ordinary JPEG, PNG and WebP pictures, the lock page in German and English at twice the text size, erasing that fails, every page at small window sizes, and 100 starts with and without an app PIN. On a Fairphone 6: updated over 1.0.32 with an app PIN, a wrong PIN refused, a picture in the list and full screen, and two pages in German with large text. Not tried: damaged pictures on a server or in a vault, a real finger on the screen, and turning the phone itself.

## v1.0.32 (2026-12-29)

with two fingers a picture or PDF you had already moved with one finger can be zoomed. Before, the second finger did nothing when it came later, and the page could stay hanging to the side until you touched the screen again.

**Fixed:** while a slow place or a large archive opens, the list is empty under the progress bar. Before, the files of the folder you came from stayed there under the new name.

**Fixed:** swiping from the left edge of the screen always closes a picture or PDF, also when it isn't the first one or when it is zoomed.

**Fixed:** the window with the checksums scrolls when your finger starts on a checksum. Before, it marked the text instead. With a mouse you can still mark it.

Checked on a PC with the phone's system and a stand-in for a finger: zooming, moving and closing pictures and PDFs, a large archive, the checksums with large text, copying, moving, deleting and extracting. On a Fairphone 6: updated over 1.0.31 with an app PIN, a picture and a PDF with a stand-in for a mouse, and large text. Not tried: a real finger on the screen, and turning the phone itself.

Not perfect yet: while a folder changes several times a second, holding a file in it does nothing.

## v1.0.31 (2026-12-29)

Holding a file that is only half in sight at the edge of the list, or holding between two files in the grid, selects it. Before, the file opened.

**Better:** more room for your files with the phone on its side: the big folder name goes away there, the path stays.

**Better:** the text in an empty folder stands above the bar at the bottom, and long menus scroll to their last line when they are higher than the window.

**Fixed:** with large text the properties of a file were wider than the screen and the close button was out of sight.

**Better:** when you turn the phone while typing, or the keyboard opens, the field you type in stays in sight and you go on typing in it, also in questions such as "New folder".

Checked on a Fairphone 6 with made-up files and a test build of the same code: update from 1.0.30 with a PIN, a wrong PIN refused, holding a file at the lower edge and between two files in the grid, copying, large text. The rest was checked on a PC with the phone's system, also deleting, moving and copying several files, and a folder with 5000 files. Not tried: turning the phone itself, a real finger, and network places with this version.

Not perfect yet: while a folder changes several times a second, holding a file in it does nothing.

## v1.0.30 (2026-12-28)

opening an archive on a server (WebDAV, SMB, FTP) no longer stops the window. Before, it could stand still until the server had answered, and with a bookmark into such an archive FilesCtrl didn't open at all. Now you see the page at once with its progress, Back works, and when the server doesn't answer it says so. (Found and checked on a PC with a made-up server.)

**Fixed:** if FilesCtrl was killed while it packed a 7z, read a file in an archive or played a sound from a vault, a copy could stay behind in its cache folder, unprotected. Copies for packing and reading now never have a name there, so nothing stays. What the player needs is deleted when you close it, when FilesCtrl or a vault locks, and at the next start. Copies left by earlier versions are deleted at the first start too.

**Fixed:** the app PIN and the saved server passwords survive a change of the phone's keyring service (from gnome-keyring to oo7). Before, a PIN changed after such a switch could end up in the keyring twice. Found by testing on a PC. Also closed: in rare cases a check at the start could keep the app from opening (seen in another Ctrl app, not in this one).

**Better:** at a large text size Places fits the screen, the choices for upper and lower case in Rename stand under each other when there is no room beside, and long buttons and answers are shown whole.

Checked on a Fairphone 6: update from 1.0.28 with a PIN, PIN changed, old PIN refused; a 7z made and opened; a sound in a vault played, its copy gone after closing it. The rest was checked on a PC with the phone's system.

## v1.0.28 (2026-12-27)

In a PDF you had scrolled, pages could stay empty and the page number could be wrong. Every page in view is drawn now, and the number is that of the page in the middle of the screen. (Tried with a PDF of 120 pages on a Fairphone 6 and on a PC with the phone's system.)
- **Fixed:** Zooming a PDF keeps the place you were looking at.
- **Fixed:** On a zoomed photo, a double tap goes back to the whole photo and a single tap hides or shows the bars. Both did nothing.

## v1.0.27 (2026-12-27)

When the first picture of a folder couldn't be shown, a damaged one for example, a tap on any other picture there could open the first one too. Going by the code, Share and Delete were then for that first one as well. Now the picture you tap opens.

- A picture that says it is larger than 110 megapixels isn't opened any more; you read "This picture is too large to show here". A small file can claim any size, and opening it could take all of the phone's memory, going by the code.
- Pictures of more than 65 megapixels keep the picture icon in a folder instead of a small picture; opening them works as before, up to 110.
- Leaving Settings while FilesCtrl asked for your finger could still turn fingerprint unlock on. The question now ends when you leave the page. (Seen on a Fairphone 6 with a stand-in fingerprint reader; not tried with a real finger.)

## v1.0.26 (2026-12-27)

**Better:** A screen reader now says the name of the delete key on the PIN page. Until now it was the only key there without one.

Checked on a PC with the phone's system: the key's name as a screen reader gets it, the PIN and the fingerprint with a stand-in reader. Checked on a Fairphone 6: the update keeps the PIN; a wrong PIN is refused. Not tried: a screen reader itself, a real finger.

## v1.0.25 (2026-12-26)

**Fixed:** in 1.0.24, when FilesCtrl locked in the split second after the right PIN while you turned the app lock off, the lock went off but the saved server passwords, private keys and remembered vault passwords could never be opened again and had to be typed in again; your files, vaults and list of servers were not touched. Now the app lock stays on then, and everything opens after the unlock. A server or vault password that is saved while the lock is being turned off stays readable too. When a finger is added to or removed from the phone, FilesCtrl asks for the PIN and turns fingerprint unlock off until you turn it on again. If you use the fingerprint: after this update FilesCtrl asks for the PIN once, then the finger works again. A message at the bottom wraps instead of being cut off. Checked on a Fairphone 6 and on a PC with the phone's system: the fault was seen there with a build of 1.0.24 that locks at exactly that moment. The fingerprint was tried with a stand-in for the reader, not with a real finger.

## v1.0.24 (2026-12-26)

**Fixed:** FilesCtrl now says so when a bookmark or a setting can't be saved, for example because the phone's storage is full. A bookmark that couldn't be removed stays in the list instead of coming back later. Turning on fingerprint unlock asks for your PIN first. Tried on the phone with test folders: a bookmark that couldn't be added or removed, a setting that couldn't be saved, and the update from 1.0.23 with a PIN. The fingerprint part was tried with a stand-in reader, not with a real finger.

## v1.0.23 (2026-12-25)

Tapping or dragging the bar of a sound file could leave the sound standing still: seen on a phone with 1.0.22 in three starts out of three and with 1.0.21 in the one start tried. In this version the same file played on in all three starts, after taps, a drag and jumps of ten seconds. Moving the bar while paused stays paused at the new place. The sound goes to the new place once the bar has been still for a quarter of a second. Tried with one MP3 file and a stand-in for the phone's sound output.

## v1.0.22 (2026-12-25)

The audio player never waits for the phone's sound service any more; when that doesn't answer, FilesCtrl says so after five seconds, or twenty for a file that isn't on this phone. Servers, bookmarks and open tabs saved while this phone's keyring doesn't answer are ordinary text until the keyring answers; they are now encrypted as soon as it does, instead of at their next change. No settings file is made while your servers or bookmarks can't be opened: it would have been one without them (going by the code). The keys of the PIN page stay in place while its text changes; at large text, taps could miss. New: short vibrations on tabs, switches and PIN keys, and a firmer one for a wrong PIN, in the same places as on Android. They follow the phone's own feedback setting. Seen on a Fairphone 6 with a stand-in for the sound service. Not tried: a file on a real server, fingerprint.

## v1.0.21 (2026-12-25)

A mirror sync that failed halfway had already deleted what was only in the destination (seen in 1.0.20). FilesCtrl now copies first and deletes last; only what stands in the way of a new file or folder still goes first. It also refuses a sync between a folder and itself when the same server was saved twice, and knows names that differ only in letter case or in how accents are written. Security: a damaged or missing file of the app lock no longer opens the app: the lock has a second copy of its file and asks the phone's keyring. While the app is locked, open menus and windows are hidden too. Damaged settings, servers and bookmarks are kept as a copy and told once; the copies go when you remove the last server or saved vault password. Turning the lock on or off on a full phone no longer loses saved vault passwords. The sync was tried on a phone between two folders; the server cases, the full phone and the saved passwords only in automatic tests.

## v1.0.20 (2026-12-25)

Fixed: moving files to or from a server could lose a file. If the server stored only part of it but reported success, FilesCtrl said "Done" and deleted the original. It now compares the size of what was stored, and keeps the original and says so if anything doesn't match.
Fixed: a damaged or cut-off file in a vault was copied as an empty file; going by the code, moving it could delete the original. It is now reported as damaged and left alone.
Folders are emptied file by file, so what was skipped, added or changed meanwhile stays. "Try again" and Replace never overwrite a file before the new one is complete. A file on a WebDAV server can be opened without opening its folder first.
Good to know: on servers sizes are compared, not contents. Uploading many small files to WebDAV takes longer because of the extra checks. Tested with a WebDAV and an SFTP test server; not with NFS, SMB or FTP.

## v1.0.19 (2026-12-24)

A text file with unsaved changes now stays open while FilesCtrl is locked. Version 1.0.18 lost unsaved text in the editor when it locked. Security: while FilesCtrl is locked, windows that open are hidden too.

## v1.0.18 (2026-12-24)

With the app lock on "As soon as you leave", opening a menu no longer locks FilesCtrl. Leaving the app still does.

## v1.0.17 (2026-12-24)

After wrong PINs, the wait goes on while FilesCtrl is closed, and a wait that is over no longer starts again when you open FilesCtrl again.

## v1.0.16 (2026-12-24)

When the phone's keyring doesn't answer at the start, FilesCtrl now says that it can't open your saved servers and bookmarks, and shows them by itself as soon as it does. A PIN that couldn't be checked is no longer called wrong and isn't counted, and the app lock doesn't turn off while the keyring isn't answering.

## v1.0.15 (2026-12-23)

"Forgot PIN?" now erases everything FilesCtrl keeps on this phone (network locations, saved passwords, bookmarks, folder shortcuts, settings) after your phone's password, and says exactly what goes, as on Android; cut off halfway, it finishes at the next start. Your own files are never touched.

## v1.0.14 (2026-12-23)

The settings now say correctly that your phone checks the fingerprint, and that saved passwords are encrypted with a key in your phone's keyring.

## v1.0.13 (2026-12-23)

"Forgot PIN?" now asks twice, forgets the saved passwords and keys first and takes the lock off last. If the app is stopped halfway, the reset is finished at the next start, before anything is shown. Your locations and files stay. Long messages are no longer cut off with large text.

## v1.0.12 (2026-12-22)

The app opens about twice as fast

## v1.0.11 (2026-12-22)

Long menu entries no longer run off the screen with large text, the page to choose an app PIN fits in French, the photo viewer's buttons are visible in light mode, checksums break over lines without an extra hyphen, and the file type, percentages and "Counting files" follow the phone's language.

## v1.0.10 (2026-12-22)

Test connection scrolls to its result, and a Windows share that can't be reached says so instead of "Wrong username or password". Network and system errors are in plain words and in your language.

## v1.0.9 (2026-12-22)

A self-signed WebDAV or FTPS certificate is now only accepted when it is the very one you confirmed: before, the connection could go on with a different certificate. Plain FTP asks once before anything is sent and is marked as not encrypted. The SMB signing and encryption switches are gone because they never did anything (the form says who decides instead), and Windows shares now need the optional gvfs-smb package, which saves 22 MB when you do not use them: the form tells you how to add it. The list ends above the + button so the menu of the last file can be reached, long titles and error texts fit, and tapping the open tab goes back to the top.

## v1.0.8 (2026-12-18)

The + button no longer floats high above the bottom bar: it sits just above it, and just above the paste card while you're copying or moving.

## v1.0.7 (2026-12-18)

The app lock is harder to get around: the PIN is also tied to a secret in the phone's keyring, the lock stays on when its settings file is removed, the app locks when the phone's screen locks, and Forgot PIN asks for the phone's password first. PINs of 10 to 12 digits fit on the lock screen. Messages appear above the tab bar.

## v1.0.6 (2026-12-16)

Final review on a real phone: layout and text fixes (labels no longer cut off, in all four languages), lower idle CPU use where found, and screenshots for GNOME Software. Details in the commits.

## v1.0.5 (2026-12-15)

The floating tab bar sits lower: 12 px above the bottom edge instead of higher up, with lists, mini player, buttons and toasts moved along.

## v1.0.4 (2026-12-15)

Fixes from a security review and testing on a real phone: the app lock checks one PIN at a time (also for Enter on a keyboard), plus app-specific fixes listed in the commits.

## v1.0.3 (2026-12-15)

Full review: memory leaks fixed, lower idle battery use, smoother scrolling with the Android blur, text grows with the system text size, no keyboard popping up on page open, a "Run in the background" switch where the app can run in the background, translations and dates in your language, and many smaller look and stability fixes.

## v1.0.2 (2026-12-14)

Screens line up with the Android app: content and top bars 20 px from both edges, no doubled top bar padding.

## v1.0.1 (2026-12-14)

Matches FilesCtrl for Android 1.21: the Ctrl Tonal look (colours from one tone, colour from the system accent by default, floating tab bar, new Places ring, Android-style top bars), the new app icon, system fonts and the 1.21 easter egg.

## v1.0.0 (2026-12-14)

First release.
