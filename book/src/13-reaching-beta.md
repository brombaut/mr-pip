# Reaching beta

*Installing, releasing and benchmarking Mr. Pip, and what beta means here.*

For the first five weeks, the only way to install Mr. Pip was to download the code and build it.
That was fine for me. For anyone else, it had to be one command.

## Making it easy to install

The first step, on November 6, was to make him work from any folder. Before that he needed four
environment variables set in every terminal. He now reads a settings file in my home folder. It
holds an API key, so he refuses to start if other users on the machine can read it.

The second step was a ready-made program to download, so that nobody needs Rust. A tool called
[cargo-dist](https://github.com/axodotdev/cargo-dist) sets up most of this:

![How a release works. I push a version tag. GitHub builds the program for two kinds of Linux machine and publishes the files on a release page. It also publishes a small npm package. When you install with npm or the install script, it downloads the program from the release page.](images/release.svg)

The files have to be public before the first release goes out, because both ways of installing
download them from there. So the project itself had to be public first.

## Before making it public

Making a project public also makes its whole history public, including anything that was deleted
since. I had the history searched for keys and passwords, and there were none. Three commits had
my work email address on them, so I had those rewritten.

I also wanted to know that the release worked before anyone could see it. On November 24 I made
a private test release, which built the program for both kinds of machine, and the one for
ordinary PCs ran. Then I deleted it and set the version back to 0.1.0.

Everything I had marked for the beta was finished before the release. That meant five weeks
where only I was using it, and I used them to change things freely. The settings file changed
format and old sessions stopped loading, and nobody else was affected.

## The first release

Version 0.1.0 came out on December 8, 2026:

```text
npm i -g mr-pip
```

Two small things came up on the day. For about a minute after publishing, npm showed a
placeholder in place of the real version. Newer versions of npm also warn about the script that
downloads the program, though the install still works.

He has two requirements that npm can't install. He needs Linux, because the file tools depend on
a Linux feature that keeps them inside a folder. He also needs ripgrep for searching code.

## What beta means

By beta I mean this:

- He's complete enough that I use him, and anyone can install him.
- The version stays below 1.0. A new version can change the settings or the saved sessions in a
  way that breaks the old ones.
- Some parts are still rough. The first time you run him without a settings file, he stops with
  an error. I'd like him to walk you through it instead.

## How good is he?

I can't say yet. I want to run him on parts of two public tests, SWE-bench Verified and Aider's
polyglot benchmark, and record how many tasks he finishes, how long they take and what they
cost. I left it until after the release so that it wouldn't hold it up.

To compare him with another agent, both have to use the same model and the same budget.
Otherwise the result mostly shows which model is better. Until I've done that, all I have to go
on is my own use.
