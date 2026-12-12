# RustDU: flows

How the common questions go, step by step, with the names of the menus and dialogs as they are in the app. The diagrams are [Mermaid](https://mermaid.js.org), which GitHub draws.

## My disk is full

```mermaid
flowchart TD
    A["Open Folder… or<br/>Scan this whole volume"] --> B["Sort by Size"]
    B --> C["Open the biggest folder,<br/>and the next"]
    C --> D["Largest files tab"]
    D --> E["Select what can go"]
    E --> F["Move to Trash… or Move to…"]
    F --> G["Dialog names the items<br/>and their size"]
    G --> H["Trash view:<br/>Restore, Delete permanently…<br/>or Empty…"]
```

## Which repositories are big, or have changes?

```mermaid
flowchart TD
    A["Scan ~/code"] --> B["Git column: branch, changed files<br/>(orange dot) or clean (green check)"]
    B --> C["Select a repository"]
    C --> D{"Next?"}
    D -- "who works in it" --> E["Inspect in Redline"]
    D -- "the project" --> F["Inspect in Hangar"]
    D -- "old and big" --> G["Move to Trash…"]
```

## A folder keeps growing

```mermaid
flowchart TD
    A["Scan, sort by Size,<br/>watch Last activity"] --> B["Select the folder"]
    B --> C["Inspect in Redline"]
    C --> D["The processes that write there,<br/>each with the reason"]
```

## From a script or over SSH

```mermaid
flowchart LR
    A["rustdu-cli ~/code"] --> T["Table or JSON"]
    B["rustdu-cli --files -n 10 ~"] --> T
    C["rustdu-cli --git ~/code"] --> T
    D["ssh server rustdu-cli --json"] --> T
```

## In Patina

```mermaid
flowchart LR
    D["RustDU: a folder or file"] -- "Inspect in Redline" --> R["Redline lists the processes<br/>using it"]
    D -- "Inspect in Hangar<br/>(a git repository)" --> H["Hangar on that project"]
    X["Redline, Hangar, Ignition, Spare"] -- "Inspect in RustDU" --> D2["RustDU scans that folder"]
```
