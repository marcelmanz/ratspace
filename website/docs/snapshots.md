# Snapshots

A snapshot saves a group of panes you can recreate in a new tab. To keep programs running, [detach from your session](sessions.md).

1. In Space (<kbd>Super</kbd>+<kbd>Space</kbd>), press <kbd>Super</kbd>+<kbd>S</kbd>.
2. Draw one rectangle that includes the **centers** of the panes you want.
3. Name the snapshot or keep the suggested name. <kbd>Enter</kbd> saves, <kbd>Esc</kbd> cancels.

<div id="walkthrough" data-demo="snapshots">

[Watch the snapshot walkthrough](https://ratspace.io/demo/snapshots.html)

</div>

Drag the dashed top edge to move the group. Click its name to fit it on screen. Moving panes leaves the saved copy unchanged.

To **add panes or components**, press <kbd>Super</kbd>+<kbd>S</kbd> and draw around the whole group plus the new panes. Press <kbd>Enter</kbd> to update it, or type a new name to keep the original saved copy.

## Manage snapshots

Press <kbd>Super</kbd>+<kbd>C</kbd> and choose **Snapshots**.

| Key | Action |
| --- | --- |
| <kbd>Enter</kbd> | Open a fresh copy in a new tab |
| <kbd>n</kbd> | Draw a new snapshot |
| <kbd>d</kbd> | Duplicate a snapshot |
| <kbd>Delete</kbd> | Delete the snapshot and leave its panes open |

## What comes back?

Snapshots restore layout, directories, component settings and connections. Shells start fresh. Ratspace asks before relaunching apps, agents or commands saved with `--resume`.

For [remote panes](remotes.md#import-into-your-current-desktop), keep the original connection open. Restoring a snapshot won't reconnect to the server.

## Share a workflow

```sh
ratspace snapshot export review review.json
ratspace snapshot import review.json team-review
ratspace snapshot restore team-review
```

**Check the JSON before sharing.** It may contain paths, agent IDs, commands and prompt templates.
