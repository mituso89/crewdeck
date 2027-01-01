import { type CSSProperties, type ReactNode, useCallback, useEffect, useEffectEvent, useMemo, useReducer, useRef, useState } from "react";

import type { Card, Conversation, CreateSchedule, MessageSent, MovePreview, OpenMovedTask, OtherComputer, Schedule, Snapshot, SubmitText, TaskSummary, TaskRecord } from "@contract";

import { CardDeck, type EnterMotion } from "./CardDeck";
import { CommandSearch } from "./CommandSearch";
import { ConversationView, DeckBar, DeckList, type DeckView } from "./DeckViews";
import { ActivityDock, TasksDock } from "./Docks";
import { ExchangeLine } from "./ExchangeLine";
import { Figure } from "./Figure";
import { FirstStart } from "./FirstStart";
import { InputPill } from "./InputPill";
import { MovedTasks } from "./MovedTasks";
import { RecordCard } from "./RecordCard";
import { Schedules } from "./Schedules";
import { KeyTeaching, KeyTip, ShortcutsContext, useKeysWhileHeld, useShortcutState } from "./Shortcuts";
import { SettingsPage } from "./SettingsPage";
import type { SettingsSection } from "./settingsState";
import { TaskBoard } from "./TaskBoard";
import { isWithTester } from "./tester";
import { GLANCE_ID, type GlanceProps, TaskGlance, useGlance } from "./TaskGlance";
import { toNewAttachments } from "./attachments";
import { commandForChord } from "./bindings";
import { cardAcceptsNote, cardAnswerForKey, needsConfirm } from "./cardKeys";
import { cardTaskKeys } from "./cardTasks";
import { buildCommands, type Command, shortcutActs } from "./commands";
import { countTasksByState } from "./counts";
import { deckReducer, emptyDeck, newAhead, newBehind, newCount, shownCardId } from "./deck";
import { aboveInput, type Receipt } from "./exchange";
import type { GlanceSource } from "./glance";
import { CoreOf, coreOf } from "./core";
import {
  conversation,
  createSchedule,
  deleteSchedule,
  movedTasks,
  onStoreChanged,
  openMovedTask,
  otherConversations,
  schedules as loadSchedules,
  setSchedulePaused,
  snapshot,
} from "./ipc";
import { chordFromEvent, isTextField } from "./keymap";
import { isRecordOf, keyWithComputer, noOthers, OthersContext, type PlacedProject, withOtherConversations, withOthers, withPlaced } from "./others";
import { closeOverlay, coversDeck, type Overlay, toggleOverlay } from "./overlay";
import { projectLabel } from "./projectLabel";
import { decisionReceipt, movedReceipt, noteReceipt, openedReceipt, startAgainReceipt, statusLine } from "./receipt";
import { isFinished, type LinkedTask, type TaskRequest, taskRequest, taskRequestReceipt } from "./record";
import { createRefresher } from "./refresher";
import { sendingText, stillSending, waitsText } from "./runsOn";
import { sendMessage } from "./sendMessage";
import { useAttachments } from "./useAttachments";
import { useFirstStart } from "./useFirstStart";
import { useMessageProject } from "./useMessageProject";
import { useOtherComputers } from "./useOtherComputers";
import { useWaitingMessages } from "./useWaitingMessages";
import { WaitingMessages } from "./WaitingMessages";

const NO_CARDS: ReadonlySet<string> = new Set();

export function App() {
  const [here, setHere] = useState<Snapshot | null>(null);
  const computers = useOtherComputers();
  const waiting = useWaitingMessages();
  const [answeredThere, setAnsweredThere] = useState(NO_CARDS);
  const listed = useMemo(() => here && withOthers(here, computers, answeredThere), [here, computers, answeredThere]);
  const [placed, setPlaced] = useState<PlacedProject[]>([]);
  const [lastPlaced, setLastPlaced] = useState<PlacedProject | null>(null);
  const everything = useMemo(() => listed && withPlaced(listed, placed), [listed, placed]);
  const snap = everything?.snap ?? null;
  const others = everything?.others ?? noOthers;
  const [deck, dispatchDeck] = useReducer(deckReducer, emptyDeck);
  const [receipt, setReceipt] = useState<Receipt | null>(null);
  const [input, setInput] = useState("");
  const [inputGrow, setInputGrow] = useState(0);
  const [typing, setTyping] = useState(false);
  const [pulseKey, setPulseKey] = useState(0);
  const [overlay, setOverlay] = useState<Overlay>("none");
  const [settingsSection, setSettingsSection] = useState<SettingsSection | null>(null);
  const settingsOpen = settingsSection !== null;
  const [view, setView] = useState<DeckView>("stack");
  const [thread, setThread] = useState<Conversation | null>(null);
  const [leavingCard, setLeavingCard] = useState<Card | null>(null);
  const [enterMotion, setEnterMotion] = useState<EnterMotion>("rise");
  const [now, setNow] = useState(() => Date.now());
  const loaded = useRef(false);
  const prevCardCount = useRef<number | null>(null);
  const inputRef = useRef<HTMLTextAreaElement>(null);
  const motionOverride = useRef<EnterMotion>(null);
  const answering = useRef(false);
  const [reply, setReply] = useState<{ cardId: string; text: string } | null>(null);
  const [confirmingId, setConfirmingId] = useState<string | null>(null);
  const [recordTaskId, setRecordTaskId] = useState<string | null>(null);
  const [record, setRecord] = useState<TaskRecord | null>(null);
  const recordShown = useRef<string | null>(null);
  const [scheduleList, setScheduleList] = useState<Schedule[] | null>(null);
  const { shown: glanceTarget, bind: bindGlance, hide: hideGlance } = useGlance();
  const [searchOpen, setSearchOpen] = useState(false);
  const searchReturn = useRef<Element | null>(null);
  const [focusRequest, setFocusRequest] = useState(0);
  const [replyFocusRequest, setReplyFocusRequest] = useState(0);
  const replyRef = useRef<HTMLInputElement>(null);
  const shortcuts = useShortcutState(searchOpen);
  const firstStart = useFirstStart(snap);

  const refresher = useMemo(
    () =>
      createRefresher(() =>
        snapshot()
          .then((next) => {
            setHere(next);
          })
          .catch((cause: unknown) => {
            setReceipt({
              text: cause instanceof Error ? cause.message : String(cause),
              error: true,
              atMs: Date.now(),
            });
          }),
      ),
    [],
  );
  const refresh = useCallback(() => {
    refresher.request();
  }, [refresher]);

  const closeSettings = useCallback(() => {
    setSettingsSection(null);
    refresher.request();
  }, [refresher]);

  useEffect(() => {
    refresher.request();
    let disposed = false;
    let unlisten: (() => void) | undefined;
    onStoreChanged(() => {
      refresher.request();
    }).then((off) => {
      if (disposed) {
        off();
      } else {
        unlisten = off;
      }
    });
    const timer = window.setInterval(() => setNow(Date.now()), 30_000);
    return () => {
      disposed = true;
      unlisten?.();
      window.clearInterval(timer);
    };
  }, [refresher]);

  const openCards = useMemo(() => snap?.openCards ?? [], [snap]);
  const cardsById = useMemo(() => new Map(openCards.map((card) => [card.id, card])), [openCards]);

  useEffect(() => {
    if (!snap) {
      return;
    }
    dispatchDeck({
      type: "sync",
      ids: openCards.map((card) => card.id),
      notes: openCards.filter((card) => card.shape.kind === "note").map((card) => card.id),
    });
    const count = openCards.length;
    if (loaded.current && prevCardCount.current !== null && count > prevCardCount.current) {
      setPulseKey((key) => key + 1);
    }
    prevCardCount.current = count;
    loaded.current = true;
  }, [snap, openCards]);

  useEffect(() => {
    if (!snap || view !== "conversation") {
      return;
    }
    let current = true;
    Promise.all([conversation(), others.list.length > 0 ? otherConversations() : []])
      .then(([next, elsewhere]) => {
        if (current) {
          setThread(withOtherConversations(next, elsewhere, others));
        }
      })
      .catch((cause: unknown) => {
        setReceipt({
          text: cause instanceof Error ? cause.message : String(cause),
          error: true,
          atMs: Date.now(),
        });
      });
    return () => {
      current = false;
    };
  }, [snap, others, view]);

  const shownId = shownCardId(deck);
  const shownCard = shownId
    ? (cardsById.get(shownId) ?? (leavingCard?.id === shownId ? leavingCard : null))
    : null;
  const shownComputer = shownCard ? others.of(shownCard.taskId) : null;
  const note = reply !== null && reply.cardId === shownId ? reply.text : "";

  const confirming = confirmingId !== null && confirmingId === shownId && view === "stack" && !coversDeck(overlay);
  if (confirmingId !== null && !confirming) {
    setConfirmingId(null);
  }

  const prevShown = useRef<string | null | undefined>(undefined);
  useEffect(() => {
    if (prevShown.current === shownId) {
      return;
    }
    const prev = prevShown.current;
    prevShown.current = shownId;
    if (shownId === null) {
      return;
    }
    if (motionOverride.current) {
      setEnterMotion(motionOverride.current);
      motionOverride.current = null;
    } else if (prev === null) {
      setEnterMotion("delayed");
    } else {
      setEnterMotion("rise");
    }
  }, [shownId]);

  useEffect(() => {
    if (overlay !== "record" || recordTaskId === null) {
      return;
    }
    const computer = others.of(recordTaskId);
    const isShown = () => recordShown.current === recordTaskId;
    if (computer && !computer.reachable && isShown()) {
      return;
    }
    let live = true;
    coreOf(computer)
      .taskRecord(recordTaskId)
      .then((next) => {
        if (live) {
          if (!isRecordOf(next, recordTaskId, others)) {
            throw new Error("The answer was about another task, so it is not shown.");
          }
          recordShown.current = next.task.id;
          setRecord(next);
          setNow(Date.now());
        }
      })
      .catch((cause: unknown) => {
        if (live && !(computer && isShown())) {
          setReceipt({
            text: cause instanceof Error ? cause.message : String(cause),
            error: true,
            atMs: Date.now(),
          });
          setOverlay("none");
        }
      });
    return () => {
      live = false;
    };
  }, [overlay, recordTaskId, snap, others]);

  useEffect(() => {
    if (overlay !== "schedules") {
      return;
    }
    let live = true;
    loadSchedules()
      .then((next) => {
        if (live) {
          setScheduleList(next);
        }
      })
      .catch((cause: unknown) => {
        if (live) {
          setReceipt({
            text: cause instanceof Error ? cause.message : String(cause),
            error: true,
            atMs: Date.now(),
          });
        }
      });
    return () => {
      live = false;
    };
  }, [overlay, snap]);

  const reloadSchedules = useCallback(() => loadSchedules().then(setScheduleList), []);

  const addSchedule = useCallback(
    (input: CreateSchedule) => createSchedule(input).then(reloadSchedules),
    [reloadSchedules],
  );

  const pauseSchedule = useCallback(
    (schedule: Schedule, paused: boolean) =>
      setSchedulePaused({ scheduleId: schedule.id, paused }).then(reloadSchedules),
    [reloadSchedules],
  );

  const removeSchedule = useCallback(
    (schedule: Schedule) => deleteSchedule(schedule.id).then(reloadSchedules),
    [reloadSchedules],
  );

  const deckIds = useMemo(() => new Set([...deck.order, ...deck.aside]), [deck.order, deck.aside]);

  const tasksById = useMemo(() => new Map((snap?.tasks ?? []).map((task) => [task.id, task])), [snap]);
  const projectsById = useMemo(
    () => new Map((snap?.projects ?? []).map((project) => [project.id, project])),
    [snap],
  );
  const keysByTaskId = useMemo(
    () => new Map((snap?.taskKeys ?? []).map((entry) => [entry.taskId, entry.key])),
    [snap],
  );

  const keyOfTaskId = useCallback((taskId: string): string => keysByTaskId.get(taskId) ?? "??", [keysByTaskId]);
  const keyOfTask = useCallback((task: TaskSummary): string => keyOfTaskId(task.id), [keyOfTaskId]);
  const fullKeyOfTaskId = useCallback(
    (taskId: string): string => keyWithComputer(keyOfTaskId(taskId), others.of(taskId)),
    [keyOfTaskId, others],
  );
  const fullKeyOfTask = useCallback((task: TaskSummary): string => fullKeyOfTaskId(task.id), [fullKeyOfTaskId]);

  const openRecord = useCallback(
    (taskId: string) => {
      hideGlance();
      const computer = others.of(taskId);
      if (computer && !computer.reachable && recordShown.current !== taskId) {
        const text = `${computer.name} is out of reach. The record of ${keyOfTaskId(taskId)} can be opened when it is connected again.`;
        setReceipt({ text, error: true, atMs: Date.now() });
        return;
      }
      setRecordTaskId(taskId);
      if (recordShown.current !== taskId) {
        recordShown.current = null;
        setRecord(null);
      }
      setOverlay("record");
    },
    [hideGlance, others, keyOfTaskId],
  );

  const resolveCard = useCallback(
    (card: Card, label: string | null, send: () => Promise<Card>) => {
      if (answering.current) {
        return;
      }
      answering.current = true;
      setLeavingCard(card);
      dispatchDeck({ type: "leave", id: card.id });
      const task = tasksById.get(card.taskId);
      const computer = others.of(card.id);
      const leave = new Promise((resolve) => window.setTimeout(resolve, 200));
      Promise.all([send(), leave])
        .then(() => {
          if (label !== null && task) {
            setReceipt({ text: decisionReceipt(label, keyWithComputer(cardTaskKeys(card, keyOfTaskId), computer)), error: false, atMs: Date.now() });
          } else {
            setReceipt({ text: noteReceipt(card.title), error: false, atMs: Date.now() });
          }
          dispatchDeck({ type: "answer", id: card.id });
          if (computer) {
            setAnsweredThere((cards) => new Set(cards).add(card.id));
          }
          setOverlay((value) => closeOverlay(value, "maximized"));
        })
        .catch((cause: unknown) => {
          dispatchDeck({ type: "stay" });
          refresh();
          setReceipt({
            text: cause instanceof Error ? cause.message : String(cause),
            error: true,
            atMs: Date.now(),
          });
        })
        .finally(() => {
          answering.current = false;
          setLeavingCard(null);
        });
    },
    [tasksById, keyOfTaskId, others, refresh],
  );

  const answer = useCallback(
    (card: Card, optionId: string | null) => {
      const sentNote =
        cardAcceptsNote(card) && reply !== null && reply.cardId === card.id
          ? reply.text.trim() || null
          : null;
      const label =
        card.shape.kind === "decision"
          ? (card.shape.options.find((option) => option.id === optionId)?.label ?? null)
          : null;
      resolveCard(card, label, () =>
        coreOf(others.of(card.id)).answerCard({ cardId: card.id, optionId, note: sentNote }),
      );
    },
    [reply, resolveCard, others],
  );

  const allowRemembered = useCallback(
    (card: Card) => {
      resolveCard(card, "Allow and remember for this project", () =>
        coreOf(others.of(card.id)).allowAndRemember({ cardId: card.id }),
      );
    },
    [resolveCard, others],
  );

  const choose = useCallback(
    (card: Card, optionId: string | null) => {
      if (needsConfirm(card, optionId)) {
        if (!answering.current) {
          setConfirmingId(card.id);
        }
        return;
      }
      answer(card, optionId);
    },
    [answer],
  );

  const confirmDiscard = useCallback(
    (card: Card) => {
      setConfirmingId(null);
      answer(card, "discard");
    },
    [answer],
  );

  const linkedTask = useCallback(
    (taskId: string): LinkedTask => {
      const task = tasksById.get(taskId);
      return { id: taskId, key: keyOfTaskId(taskId), finished: task === undefined || isFinished(task.state) };
    },
    [tasksById, keyOfTaskId],
  );

  const startAgain = useCallback(
    (from: TaskSummary): Promise<void> => {
      const computer = others.of(from.id);
      const core = coreOf(computer);
      return core
        .startTaskAgain(from.id)
        .then(({ task, created }) =>
          core.snapshot().then((next) => {
            if (computer === null) {
              setHere(next);
            }
            const key = next.taskKeys.find((entry) => entry.taskId === task.id)?.key ?? "The new task";
            const named = keyWithComputer(key, computer);
            setReceipt({ text: startAgainReceipt(keyOfTask(from), named, created), error: false, atMs: Date.now() });
          }),
        )
        .catch((cause: unknown) => {
          setReceipt({
            text: cause instanceof Error ? cause.message : String(cause),
            error: true,
            atMs: Date.now(),
          });
        });
    },
    [keyOfTask, others],
  );

  const previewMove = useCallback(() => {
    const taskId = recordTaskId ?? "";
    return coreOf(others.of(taskId)).movePreview(taskId);
  }, [recordTaskId, others]);

  const move = useCallback(
    (task: TaskSummary, version: string | null): Promise<MovePreview | null> =>
      coreOf(others.of(task.id))
        .moveTask({ taskId: task.id, version })
        .then((result) => {
          if (result.kind === "changed") {
            return result.preview;
          }
          setReceipt({ text: movedReceipt(fullKeyOfTask(task)), error: false, atMs: Date.now() });
          return null;
        })
        .finally(refresh),
    [fullKeyOfTask, others, refresh],
  );

  const showError = useCallback(
    (text: string) => setReceipt({ text, error: true, atMs: Date.now() }),
    [],
  );

  const openMoved = useCallback(
    (input: OpenMovedTask): Promise<void> =>
      openMovedTask(input).then(({ task, created }) =>
        snapshot().then((next) => {
          setHere(next);
          const key = next.taskKeys.find((entry) => entry.taskId === task.id)?.key ?? "The new task";
          setReceipt({ text: openedReceipt(key, created), error: false, atMs: Date.now() });
          openRecord(task.id);
        }),
      ),
    [openRecord],
  );

  const inFlight = useRef<SubmitText | null>(null);
  const [sending, setSending] = useState(false);
  const send = useCallback((computer: OtherComputer | null, message: SubmitText): Promise<MessageSent> | null => {
    const earlier = inFlight.current;
    if (earlier !== null) {
      if (earlier.text !== message.text || earlier.projectId !== message.projectId) {
        setReceipt({ text: stillSending, error: true, atMs: Date.now(), untilSent: true });
      }
      return null;
    }
    inFlight.current = message;
    if (computer !== null) {
      setSending(true);
      setReceipt({ text: sendingText(computer.name), error: false, atMs: Date.now(), untilSent: true });
    }
    return sendMessage(computer, message).finally(() => {
      inFlight.current = null;
      setSending(false);
      setReceipt((current) => (current?.untilSent ? null : current));
    });
  }, []);

  const requestTask = useCallback(
    (request: TaskRequest, task: TaskSummary) => {
      const key = keyOfTask(task);
      send(others.of(task.projectId), { projectId: task.projectId, text: taskRequest(request, task, key) })
        ?.then((sent) => {
          const computer = others.of(task.projectId);
          const text =
            sent === "waits" && computer ? waitsText(computer.name) : taskRequestReceipt(request, fullKeyOfTask(task));
          setReceipt({ text, error: false, atMs: Date.now() });
        })
        .catch((cause: unknown) => {
          setReceipt({
            text: cause instanceof Error ? cause.message : String(cause),
            error: true,
            atMs: Date.now(),
          });
        });
    },
    [keyOfTask, fullKeyOfTask, others, send],
  );

  const steer = useCallback((taskId: string, text: string): Promise<void> => {
    return coreOf(others.of(taskId)).steerTask({ taskId, text }).then(
      () => undefined,
      (cause: unknown) => {
        setReceipt({
          text: cause instanceof Error ? cause.message : String(cause),
          error: true,
          atMs: Date.now(),
        });
        throw cause;
      },
    );
  }, [others]);

  const answerByKey = useCallback(
    (key: number) => {
      if (!shownCard || confirming) {
        return;
      }
      const chosen = cardAnswerForKey(shownCard, key);
      if (chosen) {
        choose(shownCard, chosen.optionId);
      }
    },
    [shownCard, confirming, choose],
  );

  const page = useCallback((direction: 1 | -1) => {
    motionOverride.current = direction === 1 ? "slide-next" : "slide-prev";
    dispatchDeck({ type: direction === 1 ? "next" : "prev" });
  }, []);

  const switchView = useCallback((next: DeckView) => {
    setView(next);
    setOverlay((value) => closeOverlay(value, "maximized"));
  }, []);

  const openCard = useCallback(
    (cardId: string) => {
      dispatchDeck({ type: deck.aside.includes(cardId) ? "bringBack" : "show", id: cardId });
      setView("stack");
    },
    [deck.aside],
  );

  const putAside = useCallback((cardId: string) => {
    setOverlay((value) => closeOverlay(value, "maximized"));
    dispatchDeck({ type: "putAside", id: cardId });
  }, []);

  const openSearch = useCallback(() => {
    searchReturn.current = document.activeElement;
    hideGlance();
    setSearchOpen(true);
  }, [hideGlance]);

  const closeSearch = useCallback(() => {
    setSearchOpen(false);
    const back = searchReturn.current;
    searchReturn.current = null;
    if (back instanceof HTMLElement && back.isConnected) {
      back.focus();
    }
  }, []);

  const runCommand = useCallback(
    (command: Command) => {
      closeSearch();
      command.run();
    },
    [closeSearch],
  );

  useEffect(() => {
    if (focusRequest > 0) {
      inputRef.current?.focus();
    }
  }, [focusRequest]);

  useEffect(() => {
    if (replyFocusRequest > 0) {
      replyRef.current?.focus();
    }
  }, [replyFocusRequest]);

  const showCard = useCallback(
    (cardId: string) => {
      openCard(cardId);
      setOverlay("none");
    },
    [openCard],
  );

  const buildCommandsNow = () =>
    buildCommands(
      {
        settingsOpen,
        hasProject: (snap?.projects.length ?? 0) > 0,
        overlay,
        view,
        shownCard,
        confirming,
        index: deck.index,
        total: deck.order.length,
        away: shownComputer && !shownComputer.reachable ? shownComputer.name : null,
        tasks: snap?.tasks ?? [],
        keyOfTask: fullKeyOfTask,
        keyHint: shortcuts.value.hint,
      },
      {
        closeSettings,
        openSettings: () => setSettingsSection("general"),
        focusInput: () => setFocusRequest((count) => count + 1),
        focusReply: () => {
          setView("stack");
          setOverlay((value) => (coversDeck(value) ? "none" : value));
          setReplyFocusRequest((count) => count + 1);
        },
        setOverlay,
        showDeck: (next) => {
          setView(next);
          setOverlay((value) => (value === "maximized" || coversDeck(value) ? "none" : value));
        },
        page: (direction) => {
          setView("stack");
          setOverlay((value) => (coversDeck(value) ? "none" : value));
          page(direction);
        },
        setMaximized: (on) => {
          setView("stack");
          setOverlay((value) => (on ? "maximized" : closeOverlay(value, "maximized")));
        },
        putAside: (cardId) => {
          setOverlay((value) => (coversDeck(value) ? "none" : value));
          putAside(cardId);
        },
        answerKey: answerByKey,
        openRecord,
      },
    );
  const commandsRef = useRef(buildCommandsNow);
  useEffect(() => {
    commandsRef.current = buildCommandsNow;
  });

  const { bindings, platform } = shortcuts.value;
  const { learn } = shortcuts;
  useKeysWhileHeld(platform);
  useEffect(() => {
    const onKey = (event: KeyboardEvent) => {
      const chord = chordFromEvent(event, platform);
      const id = chord ? commandForChord(bindings, chord) : null;
      if (id && shortcutActs(id, { typing: isTextField(event.target), searchOpen })) {
        if (id === "search.open") {
          event.preventDefault();
          learn(id);
          if (searchOpen) {
            closeSearch();
          } else {
            openSearch();
          }
          return;
        }
        event.preventDefault();
        const command = commandsRef.current().find((candidate) => candidate.id === id);
        if (command && command.disabledReason === null) {
          learn(id);
          command.run();
        }
        return;
      }
      if (searchOpen || settingsOpen) {
        return;
      }
      if (event.key === "Escape") {
        if (confirming) {
          setConfirmingId(null);
        } else if (overlay !== "none") {
          setOverlay("none");
        } else if (
          document.activeElement instanceof HTMLInputElement ||
          document.activeElement instanceof HTMLTextAreaElement
        ) {
          document.activeElement.blur();
        }
      }
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [bindings, platform, learn, overlay, confirming, settingsOpen, searchOpen, openSearch, closeSearch]);

  const showRemoved = useCallback(
    (text: string) => setReceipt({ text, error: false, atMs: Date.now() }),
    [],
  );
  const messageProject = useMessageProject(snap?.projects, others.of, showRemoved);
  const { project: targetProject, label: targetLabel, choose: chooseProject, sent: projectSent, announce } = messageProject;

  const targetComputer = targetProject ? others.of(targetProject.id) : null;
  const attachments = useAttachments(targetProject, targetComputer);
  const { items: attached, blocked, sent: attachmentsSent } = attachments;

  const startDraft = () => {
    if (input.length === 0 && attached.length === 0 && targetProject) {
      chooseProject(targetProject.id);
    }
  };

  const projectPlaced = useCallback((project: PlacedProject) => {
    setPlaced((current) => [...current, project]);
    setLastPlaced(project);
  }, []);

  const takePlaced = useEffectEvent(({ project, notice, movedId }: PlacedProject) => {
    const isWriting = input.length > 0 || attached.length > 0;
    const goesAlong = isWriting && messageProject.wasFor(movedId);
    const whyMoved = isWriting ? messageProject.whyMoved() : null;
    if (!isWriting || goesAlong) {
      chooseProject(project.id);
    }
    const text = goesAlong
      ? `${notice} The message you are writing goes there too.`
      : [whyMoved, notice].filter((part) => part !== null).join(" ");
    announce(text);
    setReceipt({ text, error: false, atMs: Date.now() });
  });
  useEffect(() => {
    if (lastPlaced) {
      takePlaced(lastPlaced);
    }
  }, [lastPlaced]);

  const isListed = useCallback((id: string) => listed?.snap.projects.some((project) => project.id === id) ?? false, [listed]);
  useEffect(() => {
    setPlaced((current) =>
      current.some(({ project }) => isListed(project.id)) ? current.filter(({ project }) => !isListed(project.id)) : current,
    );
  }, [placed, isListed]);

  const changeInput = (text: string) => {
    startDraft();
    setInput(text);
  };

  const submit = useCallback(() => {
    const text = input.trim();
    if ((!text && attached.length === 0) || !targetProject || !targetLabel) {
      return;
    }
    if (blocked !== null) {
      setReceipt({ text: blocked, error: true, atMs: Date.now() });
      return;
    }
    const files = attached.length > 0 ? { attachments: toNewAttachments(attached) } : {};
    const answer = send(targetComputer, { projectId: targetProject.id, text, ...files });
    if (answer && targetComputer) {
      announce(sendingText(targetComputer.name));
    }
    answer
      ?.then((sent) => {
        const waits = sent === "waits" && targetComputer ? waitsText(targetComputer.name) : null;
        projectSent(targetProject.id, waits ?? `Sent to ${targetLabel.full}`);
        if (waits) {
          setReceipt({ text: waits, error: false, atMs: Date.now() });
        }
        setInput((current) => (current === input ? "" : current));
        attachmentsSent(attached);
      })
      .catch((cause: unknown) => {
        setReceipt({
          text: cause instanceof Error ? cause.message : String(cause),
          error: true,
          atMs: Date.now(),
        });
      });
  }, [input, attached, blocked, targetProject, targetComputer, targetLabel, send, announce, projectSent, attachmentsSent]);

  const deckVisible =
    !coversDeck(overlay) && (deck.order.length > 0 || deck.aside.length > 0 || view !== "stack");
  const figureCovered = deckVisible && (view !== "stack" || shownCard !== null);
  const figureDimmed = coversDeck(overlay) || figureCovered;
  const glanceTask = glanceTarget ? tasksById.get(glanceTarget.taskId) : undefined;
  const shownGlance =
    glanceTarget && glanceTask && (glanceTarget.source === "row" ? overlay === "tasks" : !figureDimmed)
      ? glanceTarget
      : null;

  useEffect(() => {
    if (glanceTarget && !shownGlance) {
      hideGlance();
    }
  }, [glanceTarget, shownGlance, hideGlance]);

  const search = searchOpen ? (
    <CommandSearch commands={buildCommandsNow()} onClose={closeSearch} onRun={runCommand} />
  ) : null;

  const teaching = shortcuts.teaching ? (
    <KeyTeaching teaching={shortcuts.teaching} onDismiss={shortcuts.dismissTeaching} />
  ) : null;
  const provide = (children: ReactNode) => (
    <ShortcutsContext.Provider value={shortcuts.value}>
      <OthersContext.Provider value={others}>{children}</OthersContext.Provider>
    </ShortcutsContext.Provider>
  );

  if (settingsSection !== null) {
    return provide(
      <>
        <SettingsPage
          initialSection={settingsSection}
          onClose={closeSettings}
          onProjectAdded={settingsSection === "projects" ? closeSettings : undefined}
          onProjectPlaced={projectPlaced}
          onPlacingFailed={showError}
        />
        {search}
        {teaching}
      </>,
    );
  }

  if (!snap || !here) {
    return provide(<main className="win">{search}</main>);
  }

  const counts = countTasksByState(snap.tasks);
  const waitingCount = deck.order.length;
  const workingCount = counts.running ?? 0;
  const projectName = snap.projects.length === 1 ? projectLabel(snap.projects[0], snap.projects, others.of).full : null;
  const chipName = projectName ?? "All projects";
  const quietLine = statusLine(workingCount, projectName);
  const showSteps = firstStart && !coversDeck(overlay) && !deckVisible;
  const glanceProps = (taskId: string, source: GlanceSource): GlanceProps => ({
    ...bindGlance(taskId, source),
    "aria-describedby":
      shownGlance?.taskId === taskId && shownGlance.source === source ? GLANCE_ID : undefined,
  });
  const cardsOf = (ids: string[]) =>
    ids.flatMap((id) => {
      const card = cardsById.get(id);
      return card ? [card] : [];
    });
  const taskTitleOf = (taskId: string) => tasksById.get(taskId)?.title ?? "";
  const maximized = overlay === "maximized" && view === "stack" && shownCard !== null;

  return provide(
    <main className="win" style={{ "--input-grow": `${inputGrow}px` } as CSSProperties}>
      <div className="chip">
        {chipName}
        <span className="mono">
          {" "}&middot; {waitingCount} waiting &middot; {workingCount} working
        </span>
      </div>
      <div className="top-icons">
        <button
          type="button"
          className="icon-btn"
          aria-label="Task board"
          onClick={(event) => {
            if (event.detail > 0) {
              event.currentTarget.blur();
            }
            shortcuts.value.clicked("board.toggle", event);
            setOverlay((value) => toggleOverlay(value, "board"));
          }}
        >
          <svg width="15" height="15" viewBox="0 0 15 15" fill="none" stroke="currentColor" strokeWidth="1.5" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true">
            <rect x="1.5" y="1.5" width="12" height="12" rx="2" />
            <path d="M6 1.5v12M10.5 1.5v12" />
          </svg>
          <KeyTip id="board.toggle" name="Task board" />
        </button>
        <button
          type="button"
          className="icon-btn"
          aria-label="Schedules"
          onClick={(event) => {
            if (event.detail > 0) {
              event.currentTarget.blur();
            }
            shortcuts.value.clicked("schedules.toggle", event);
            setOverlay((value) => toggleOverlay(value, "schedules"));
          }}
        >
          <svg width="15" height="15" viewBox="0 0 15 15" fill="none" stroke="currentColor" strokeWidth="1.5" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true">
            <circle cx="7.5" cy="7.5" r="6" />
            <path d="M7.5 4v3.5l2.5 1.5" />
          </svg>
          <KeyTip id="schedules.toggle" name="Schedules" />
        </button>
        <button
          type="button"
          className="icon-btn"
          aria-label="Settings"
          onClick={(event) => {
            shortcuts.value.clicked("settings.open", event);
            setSettingsSection("general");
          }}
        >
          <svg width="15" height="15" viewBox="0 0 15 15" fill="none" stroke="currentColor" strokeWidth="1.5" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true">
            <circle cx="7.5" cy="7.5" r="2" />
            <path d="M12.4 9.4a1.1 1.1 0 0 0 .22 1.21l.06.06a1.33 1.33 0 1 1-1.88 1.88l-.06-.06a1.1 1.1 0 0 0-1.21-.22 1.1 1.1 0 0 0-.67 1.01v.17a1.33 1.33 0 1 1-2.66 0v-.09a1.1 1.1 0 0 0-.72-1.01 1.1 1.1 0 0 0-1.21.22l-.06.06a1.33 1.33 0 1 1-1.88-1.88l.06-.06a1.1 1.1 0 0 0 .22-1.21 1.1 1.1 0 0 0-1.01-.67h-.17a1.33 1.33 0 1 1 0-2.66h.09a1.1 1.1 0 0 0 1.01-.72 1.1 1.1 0 0 0-.22-1.21l-.06-.06a1.33 1.33 0 1 1 1.88-1.88l.06.06a1.1 1.1 0 0 0 1.21.22h.05a1.1 1.1 0 0 0 .67-1.01v-.17a1.33 1.33 0 1 1 2.66 0v.09a1.1 1.1 0 0 0 .67 1.01 1.1 1.1 0 0 0 1.21-.22l.06-.06a1.33 1.33 0 1 1 1.88 1.88l-.06.06a1.1 1.1 0 0 0-.22 1.21v.05a1.1 1.1 0 0 0 1.01.67h.17a1.33 1.33 0 1 1 0 2.66h-.09a1.1 1.1 0 0 0-1.01.67Z" />
          </svg>
          <KeyTip id="settings.open" name="Settings" />
        </button>
      </div>
      {showSteps && (
        <FirstStart
          projectName={snap.projects[0]?.name ?? null}
          onOpenSettings={setSettingsSection}
          onWriteTask={() => setFocusRequest((count) => count + 1)}
        />
      )}
      <div className="center">
        <Figure
          tasks={snap.tasks}
          typing={typing && input.length > 0}
          dimmed={figureDimmed || showSteps}
          covered={figureCovered || showSteps}
          pulseKey={pulseKey}
          labelOf={fullKeyOfTaskId}
          onOpen={openRecord}
          glance={(taskId) => glanceProps(taskId, "worker")}
          held={shownGlance?.source === "worker"}
        />
      </div>
      {overlay === "board" && (
        <TaskBoard
          tasks={snap.tasks}
          keyOf={keyOfTask}
          projectNameOf={(task) => projectsById.get(task.projectId)?.name ?? "Unknown project"}
          isWithTester={(task) => isWithTester(task.id, openCards)}
          now={now}
          onClose={(event) => {
            shortcuts.value.clicked("board.toggle", event);
            setOverlay("none");
          }}
          onOpen={(task) => openRecord(task.id)}
          onMoved={() => setOverlay("moved")}
        />
      )}
      {overlay === "moved" && (
        <MovedTasks
          projects={here.projects}
          now={now}
          load={movedTasks}
          onOpen={openMoved}
          onLateError={showError}
          onClose={() => setOverlay("none")}
        />
      )}
      {overlay === "schedules" && (
        <Schedules
          schedules={scheduleList}
          projects={here.projects}
          onClose={(event) => {
            shortcuts.value.clicked("schedules.toggle", event);
            setOverlay("none");
          }}
          onCreate={addSchedule}
          onSetPaused={pauseSchedule}
          onDelete={removeSchedule}
        />
      )}
      {overlay === "record" && record && record.task.id === recordTaskId && (
        <CoreOf computer={others.of(record.task.id)}>
          <RecordCard
            key={record.task.id}
            record={record}
            taskKey={keyOfTask(record.task)}
            projectName={projectsById.get(record.task.projectId)?.name ?? "Unknown project"}
            computer={others.of(record.task.id)}
            now={now}
            shownCardIds={deckIds}
            onClose={() => setOverlay("none")}
            onShowCard={showCard}
            onRequest={(request) => requestTask(request, record.task)}
            onSteer={(text) => steer(record.task.id, text)}
            linkedTask={linkedTask}
            onOpenTask={openRecord}
            onStartAgain={() => startAgain(record.task)}
            onMovePreview={previewMove}
            onMove={(version) => move(record.task, version)}
            onLateMoveResult={(text) => showError(`${fullKeyOfTask(record.task)}: ${text}`)}
          />
        </CoreOf>
      )}
      {deckVisible && (
        <div className={maximized ? "stack maximized" : "stack"}>
          {view === "stack" && shownCard && (
            <CoreOf computer={shownComputer}>
              <CardDeck
                key={shownCard.id}
                card={shownCard}
                taskKeyLabel={cardTaskKeys(shownCard, keyOfTaskId)}
                stackDepth={deck.order.length - deck.index}
                maximized={maximized}
                leaving={deck.leaving === shownCard.id}
                enterMotion={enterMotion}
                note={note}
                replyRef={replyRef}
                onNoteChange={(text) => setReply({ cardId: shownCard.id, text })}
                confirming={confirming}
                computer={shownComputer}
                now={now}
                sharingOn={projectsById.get(tasksById.get(shownCard.taskId)?.projectId ?? "")?.shareCards ?? false}
                onAnswer={choose}
                onConfirm={confirmDiscard}
                onKeep={() => setConfirmingId(null)}
                onAllowAndRemember={allowRemembered}
                onToggleMaximize={() => setOverlay((value) => toggleOverlay(value, "maximized"))}
                onPutAside={() => putAside(shownCard.id)}
              />
            </CoreOf>
          )}
          {view === "list" && (
            <DeckList
              waiting={cardsOf(deck.order)}
              aside={cardsOf(deck.aside)}
              seen={deck.seen}
              keyOfTaskId={keyOfTaskId}
              taskTitleOf={taskTitleOf}
              now={now}
              onOpen={openCard}
            />
          )}
          {view === "conversation" && (
            <ConversationView
              conversation={thread}
              openIds={new Set(cardsById.keys())}
              keyOfTaskId={keyOfTaskId}
              now={now}
              onOpen={openCard}
            />
          )}
          <DeckBar
            view={view}
            position={deck.index + 1}
            total={deck.order.length}
            newCount={newCount(deck)}
            newAhead={newAhead(deck)}
            newBehind={newBehind(deck)}
            asideCount={deck.aside.length}
            delayed={view === "stack" && enterMotion === "delayed" && shownCard !== null && deck.leaving !== shownCard.id}
            hidden={maximized}
            onView={switchView}
            onPage={page}
          />
        </div>
      )}
      {(() => {
        const above = aboveInput(snap.exchange ?? null, receipt, now);
        if (above.kind === "exchange") {
          const sentTo = projectsById.get(above.projectId);
          return <ExchangeLine project={sentTo ? projectLabel(sentTo, snap.projects, others.of) : null} text={above.text} reply={above.reply} />;
        }
        if (above.kind === "receipt") {
          return <div className={above.error ? "receipt error" : "receipt"} title={above.text}>{above.text}</div>;
        }
        return <div className="receipt status">{quietLine ?? ""}</div>;
      })()}
      <InputPill
        ref={inputRef}
        value={input}
        attachments={attachments}
        onAttach={startDraft}
        projects={messageProject.projects}
        project={targetProject}
        projectLabel={targetLabel}
        projectWaits={targetProject !== null && !isListed(targetProject.id)}
        sending={sending}
        announcement={messageProject.announcement}
        onChange={changeInput}
        onSubmit={submit}
        onTyping={setTyping}
        onGrow={setInputGrow}
        onAddProject={() => setSettingsSection("projects")}
        onChooseProject={chooseProject}
      />
      <WaitingMessages waiting={waiting} computers={others.list} projects={snap.projects} />
      <ActivityDock
        activity={snap.activity}
        keyOfTask={keyOfTaskId}
        expanded={overlay === "activity"}
        onToggle={(event) => {
          shortcuts.value.clicked("activity.toggle", event);
          setOverlay((value) => toggleOverlay(value, "activity"));
        }}
        now={now}
      />
      <TasksDock
        tasks={snap.tasks}
        waiting={waitingCount}
        keyOf={keyOfTask}
        expanded={overlay === "tasks"}
        onToggle={(event) => {
          shortcuts.value.clicked("tasks.toggle", event);
          setOverlay((value) => toggleOverlay(value, "tasks"));
        }}
        onOpen={(task) => openRecord(task.id)}
        glance={(task) => glanceProps(task.id, "row")}
        now={now}
      />
      {shownGlance && glanceTask && (
        <CoreOf computer={others.of(glanceTask.id)}>
          <TaskGlance
            key={`${shownGlance.source}:${shownGlance.taskId}`}
            task={glanceTask}
            taskKey={keyOfTask(glanceTask)}
            projectName={projectsById.get(glanceTask.projectId)?.name ?? "Unknown project"}
            source={shownGlance.source}
            anchor={shownGlance.anchor}
            activity={snap.activity}
            version={snap}
            now={now}
            withTester={isWithTester(glanceTask.id, openCards)}
            onClose={hideGlance}
          />
        </CoreOf>
      )}
      {search}
      {teaching}
    </main>,
  );
}
