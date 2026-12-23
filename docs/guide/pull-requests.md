# Pull requests

hideGit shows the pull requests on GitHub that involve you, and tells you when one needs you. Everything else in
hideGit works without an account.

## Sign in

1. Open the settings with `Cmd+,` and choose **GitHub account**. **Sign in to GitHub…** in the list of pull requests
   leads there too.
2. Press **Sign in with a browser**. hideGit shows a code.
3. Press **Open the page**, enter the code there and approve it. hideGit notices by itself.

You can also paste a personal access token on the same page. Signing out is there as well.

What keeps you signed in is stored in your system's keychain, and never in a file.

If the list says that **the hideGit app is not installed on this repository**, press **Install hideGit on GitHub**
and choose the repositories it may read. In an organisation, an owner may have to approve it.

## The list

Your pull requests are in three groups: **Yours**, **Awaiting your review** and **Assigned to you**. Each shows its
review, its checks and whether it conflicts. Choose one to read it, or open it on GitHub from its menu.

## Open a pull request

Publish your branch, then choose **New pull request…** under the list. Write a title and a description, and press
**Open**. It goes into the main branch of the repository.

hideGit looks at the repository that `origin` is. If you push to a fork of it under another name, the pull request comes
from there. If `origin` is itself your fork, the pull requests are those of the fork: open one for the project on GitHub.

## Notifications

![Three desktop notifications: a review requested, a failed check and a new conflict](../../site/assets/alerts.png)

hideGit can notify you while it is open. In the settings, under **Pull request alerts**, choose about what:

- a review is requested from you
- somebody reviews or comments on your pull request
- its checks fail, or pass (this one is off until you turn it on)
- it starts to conflict
- it is merged or closed

**Quiet hours** keep the evenings silent, and **Muted repositories** silence one repository. What you do yourself
never notifies you.

## Other servers

Pull requests are for GitHub only. Cloning, pulling and pushing work with any Git server.
