# Writer's notes (not published)

This file sits outside `src/`, so mdBook never builds it. It maps each chapter to the
issues to research. The book text itself must never mention issue numbers, repo files,
docs pages or commits (#117).

## How to write a chapter

- Follow the `write-document` skill as a signed piece: first person ("I"), as Ben. Then do a
  separate `make-it-sound-human` pass. `write-document` wins where they differ.
- The four sections in each stub (the problem, the first attempt, what changed and why, how it
  works now) are what to cover, not fixed headings. Name each heading for what it holds.
- Every paragraph has to earn its place. Before finishing, say in one line what each paragraph
  gives the reader. Cut it if it repeats another one, or if it is an anecdote that doesn't say
  what it shows. Put an example right next to the claim it supports.
- Keep it short: about 800 words a chapter, and one or two paragraphs for each lesson. Leave
  out the blow-by-blow of how a decision was reached.
- No jokes, slogans or lines in Pip's voice anywhere, including the cover and the line under each
  chapter title. That line says what the chapter covers. No opening quotes (Ben, 2026-12-29).
- Use a diagram wherever one can show the idea (Ben, 2026-12-29). Decide this before writing the
  prose: go through the sections and ask what each could show. Two kinds:
  - simple, cartoon-style workflows for what happens step by step
  - more detailed system architecture diagrams for how the parts fit together

  Put each diagram next to the text it explains, and cut the prose it replaces. A diagram has to
  earn its place like a paragraph does. Cartoon style is for the drawing: labels and captions
  stay plain. Use the book's colors, keep the text readable at the page's width, and give every
  image alt text. The SVGs in `docs/img/` can be adapted, without their references to the repo.
- Check every date, number and quote against the issues and commits. Never invent Ben's
  reasons or opinions: if the sources don't give one, ask him.

Build locally with `mdbook build book` (output in `book/book/`, ignored by git).

| Chapter | Research |
|---|---|
| 1. Concept | #29, #42, roadmap "Project direction", Huntley's workshop |
| 2. The API client and the chat loop | #1–#7, #24, #40, #62 |
| 3. Tools and approvals | #8–#16, #36, #70 |
| 4. Search, diagnostics and first release checks | #17–#20, #23, #54, #59 |
| 5. The system prompt | #51, #55, #57, #58, #71, #147 |
| 6. The TUI | #39, #53, #66, #82, #94, #103, #119, #129, #144 |
| 7. Memory and context | #41, #46, #60, #83, #96, #97, #112, #115, #121, #122, #134, #143 |
| 8. Safety under autonomy | #68, #69, #113, #141, #150, #151 |
| 9. From agent to orchestrator | #31, #49, #61, #75, #76, #93, #99, #114, #136 |
| 10. Running a crew | #105, #116, #118, #120, #123, #125, #127, #128, #131, #140, #145, #146, #148 |
| 11. Models and providers | #34, #49, #84, #85, #126, #130, #133, #135, #137, #138, #139, #142, #149 |
| 12. Working with coding agents on a coding agent | #104, #107, #108, #109, full commit history |
| 13. Reaching beta | #38, #52, #98, CHANGELOG |
| 14. Lessons learned | all of the above |
