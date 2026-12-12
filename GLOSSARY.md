# berth

berth runs one background dev instance for each worktree. These are the words that its commands, its guide, and its code use for what it manages.

## Language

**Worktree**:
One checkout of a git repository on disk: a directory that has a `.git` entry.
_Avoid_: Checkout, clone

**Instance**:
Everything that berth runs and keeps for one worktree. A worktree has at most one, and it exists from its first `up` until `down`, whether or not it runs.
_Avoid_: Environment, session

**Repository**:
The worktrees that share one git directory: a main checkout and its linked worktrees. Two separate clones of one remote are two repositories.
_Avoid_: Repo, project

**Helper**:
A function that berth offers to the Lua code of a component file or a port mapper file.
_Avoid_: Standard library, stdlib (those name Lua's own library)

**Project**:
A configuration layer of the user that applies to every worktree whose remote matches it. Two separate clones of one remote belong to one project.
