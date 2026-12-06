import type { PermissionResult } from "@anthropic-ai/claude-agent-sdk";
import type {
  Json,
  PermissionOption,
  PermissionOutcome,
  PermissionRequest,
  QuestionAnnotation,
  QuestionOption,
  QuestionOutcome,
  QuestionRequest,
  ToolCall,
  ToolCallUpdateFields,
} from "../types.js";
import { asRecordOrNull } from "./shared.js";
import { emitPermissionRequestEvent, emitQuestionRequestEvent } from "./events.js";
import { bridgeLogger, LOG_TARGETS } from "./logger.js";
import { emitToolCallUpdate, setToolCallStatus } from "./tool_calls.js";
import type { SessionState } from "./session_lifecycle.js";
import { questionIdleTimeout } from "./question_timing.js";
import { waitForAnswer } from "./pending_answer.js";
import { emitInteractionCancelled } from "./events.js";

export type AskUserQuestionOption = {
  label: string;
  description: string;
  preview?: string;
};

export type AskUserQuestionPrompt = {
  question: string;
  header: string;
  multiSelect: boolean;
  options: AskUserQuestionOption[];
};

export const ASK_USER_QUESTION_TOOL_NAME = "AskUserQuestion";
export const QUESTION_CHOICE_KIND = "question_choice";

type QuestionResultAnnotation = QuestionAnnotation & { unanswered?: "skipped" };

export const EXIT_PLAN_MODE_TOOL_NAME = "ExitPlanMode";
export const PLAN_APPROVE_KIND = "plan_approve";
export const PLAN_REJECT_KIND = "plan_reject";

export async function requestExitPlanModeApproval(
  session: SessionState,
  toolUseId: string,
  inputData: Record<string, unknown>,
  baseToolCall: ToolCall,
  signal?: AbortSignal,
): Promise<PermissionResult> {
  const options: PermissionOption[] = [
    {
      option_id: "approve",
      name: "Approve",
      description: "Approve the plan and continue",
      kind: PLAN_APPROVE_KIND,
    },
    {
      option_id: "reject",
      name: "Reject",
      description: "Reject the plan",
      kind: PLAN_REJECT_KIND,
    },
  ];

  const request: PermissionRequest = {
    tool_call: baseToolCall,
    options,
  };

  const outcome = await waitForAnswer<
    PermissionOutcome,
    import("./session_lifecycle.js").PendingPermission
  >(
    session.pendingPermissions,
    toolUseId,
    (onOutcome) => ({
      onOutcome,
      toolName: EXIT_PLAN_MODE_TOOL_NAME,
      inputData,
    }),
    () => {
      bridgeLogger.info({
        target: LOG_TARGETS.BRIDGE_PERMISSION,
        eventName: "permission_request_created",
        message: "exit plan mode permission request created",
        outcome: "start",
        sessionId: session.sessionId,
        toolCallId: toolUseId,
        count: request.options.length,
        fields: {
          tool_name: EXIT_PLAN_MODE_TOOL_NAME,
          option_count: request.options.length,
        },
      });
      emitPermissionRequestEvent(session.sessionId, request);
    },
    signal,
    () => {
      emitInteractionCancelled(session.sessionId, toolUseId);
      return { outcome: "cancelled" };
    },
  );

  if (outcome.outcome !== "selected" || outcome.option_id === "reject") {
    setToolCallStatus(session, toolUseId, "failed", "Plan rejected");
    return { behavior: "deny", message: "Plan rejected", toolUseID: toolUseId };
  }

  return { behavior: "allow", updatedInput: inputData, toolUseID: toolUseId };
}

export function parseAskUserQuestionPrompts(
  inputData: Record<string, unknown>,
): AskUserQuestionPrompt[] {
  const rawQuestions = Array.isArray(inputData.questions) ? inputData.questions : [];
  const prompts: AskUserQuestionPrompt[] = [];

  for (const rawQuestion of rawQuestions) {
    const questionRecord = asRecordOrNull(rawQuestion);
    if (!questionRecord) {
      continue;
    }
    const question =
      typeof questionRecord.question === "string" ? questionRecord.question.trim() : "";
    if (!question) {
      continue;
    }
    const headerRaw = typeof questionRecord.header === "string" ? questionRecord.header.trim() : "";
    const header = headerRaw || `Q${prompts.length + 1}`;
    const multiSelect = Boolean(questionRecord.multiSelect);
    const rawOptions = Array.isArray(questionRecord.options) ? questionRecord.options : [];
    const options: AskUserQuestionOption[] = [];
    for (const rawOption of rawOptions) {
      const optionRecord = asRecordOrNull(rawOption);
      if (!optionRecord) {
        continue;
      }
      const label = typeof optionRecord.label === "string" ? optionRecord.label.trim() : "";
      const description =
        typeof optionRecord.description === "string" ? optionRecord.description.trim() : "";
      const preview = typeof optionRecord.preview === "string" ? optionRecord.preview.trim() : "";
      if (!label) {
        continue;
      }
      options.push({
        label,
        description,
        ...(preview.length > 0 ? { preview } : {}),
      });
    }
    if (options.length < 2) {
      continue;
    }
    prompts.push({ question, header, multiSelect, options });
  }

  return prompts;
}

function askUserQuestionOptions(prompt: AskUserQuestionPrompt): QuestionOption[] {
  return prompt.options.map((option, index) => ({
    option_id: `question_${index}`,
    label: option.label,
    description: option.description,
    ...(option.preview ? { preview: option.preview } : {}),
  }));
}

function askUserQuestionPromptRawInput(
  prompt: AskUserQuestionPrompt,
  index: number,
  total: number,
): Json {
  return {
    prompt: {
      question: prompt.question,
      header: prompt.header,
      multi_select: prompt.multiSelect,
      options: prompt.options.map((option, optionIndex) => ({
        option_id: `question_${optionIndex}`,
        label: option.label,
        description: option.description,
        ...(option.preview ? { preview: option.preview } : {}),
      })),
    },
    question_index: index,
    total_questions: total,
  };
}

function askUserQuestionPromptToolCall(
  base: ToolCall,
  prompt: AskUserQuestionPrompt,
  index: number,
  total: number,
): ToolCall {
  return {
    ...base,
    title: prompt.question,
    raw_input: askUserQuestionPromptRawInput(prompt, index, total),
  };
}

function buildQuestionRequest(
  promptToolCall: ToolCall,
  prompt: AskUserQuestionPrompt,
  index: number,
  total: number,
): QuestionRequest {
  return {
    tool_call: promptToolCall,
    prompt: {
      question: prompt.question,
      header: prompt.header,
      multi_select: prompt.multiSelect,
      options: askUserQuestionOptions(prompt),
    },
    question_index: index,
    total_questions: total,
  };
}

function askUserQuestionTranscript(
  answers: Array<{ header: string; question: string; answer: string }>,
): string {
  return answers.map((entry) => `${entry.header}: ${entry.answer}\n  ${entry.question}`).join("\n");
}

function askUserQuestionCompletedRawInput(
  prompts: AskUserQuestionPrompt[],
  answers: Record<string, string>,
  annotations: Record<string, QuestionResultAnnotation>,
  questionResults: Json[],
): Json {
  return {
    questions: prompts.map((prompt) => ({
      question: prompt.question,
      header: prompt.header,
      multiSelect: prompt.multiSelect,
      options: prompt.options.map((option) => ({
        label: option.label,
        description: option.description,
        ...(option.preview ? { preview: option.preview } : {}),
      })),
    })),
    answers,
    ...(Object.keys(annotations).length > 0
      ? { annotations: questionAnnotationsJson(annotations) }
      : {}),
    question_results: questionResults,
  };
}

function questionAnnotationsJson(annotations: Record<string, QuestionResultAnnotation>): {
  [key: string]: Json;
} {
  return Object.fromEntries(
    Object.entries(annotations).map(([question, annotation]) => [
      question,
      {
        ...(annotation.preview ? { preview: annotation.preview } : {}),
        ...(annotation.notes ? { notes: annotation.notes } : {}),
        ...(annotation.unanswered ? { unanswered: annotation.unanswered } : {}),
      },
    ]),
  );
}

function deriveAnnotation(
  selectedOptions: QuestionOption[],
  annotation?: QuestionAnnotation,
): QuestionAnnotation | undefined {
  const preview = annotation?.preview?.trim().length
    ? annotation.preview
    : selectedOptions
        .map((option) => option.preview?.trim() ?? "")
        .filter((previewText) => previewText.length > 0)
        .join("\n\n");
  const notes = annotation?.notes?.trim().length ? annotation.notes.trim() : undefined;
  if (!preview && !notes) {
    return undefined;
  }
  return {
    ...(preview ? { preview } : {}),
    ...(notes ? { notes } : {}),
  };
}

export async function requestAskUserQuestionAnswers(
  session: SessionState,
  toolUseId: string,
  inputData: Record<string, unknown>,
  baseToolCall: ToolCall,
  signal?: AbortSignal,
): Promise<PermissionResult> {
  const prompts = parseAskUserQuestionPrompts(inputData);
  if (prompts.length === 0) {
    return { behavior: "allow", updatedInput: inputData, toolUseID: toolUseId };
  }

  const answers: Record<string, string> = {};
  const annotations: Record<string, QuestionResultAnnotation> = {};
  const transcript: Array<{
    header: string;
    question: string;
    answer: string;
  }> = [];
  const questionResults: Json[] = [];
  const idleTimeout = await questionIdleTimeout(session.query);

  for (const [index, prompt] of prompts.entries()) {
    const promptToolCall = askUserQuestionPromptToolCall(
      baseToolCall,
      prompt,
      index,
      prompts.length,
    );
    const fields: ToolCallUpdateFields = {
      title: promptToolCall.title,
      status: "in_progress",
      raw_input: promptToolCall.raw_input,
    };
    emitToolCallUpdate(session, toolUseId, fields, "status");

    const request = buildQuestionRequest(promptToolCall, prompt, index, prompts.length);
    if (idleTimeout !== undefined) request.idle_timeout_ms = idleTimeout;
    const outcome = await waitForAnswer<
      QuestionOutcome,
      import("./session_lifecycle.js").PendingQuestion
    >(
      session.pendingQuestions,
      toolUseId,
      (onOutcome) => ({
        onOutcome,
        toolName: ASK_USER_QUESTION_TOOL_NAME,
        inputData,
      }),
      () => {
        bridgeLogger.info({
          target: LOG_TARGETS.BRIDGE_PERMISSION,
          eventName: "question_request_created",
          message: "ask user question request created",
          outcome: "start",
          sessionId: session.sessionId,
          toolCallId: toolUseId,
          count: request.prompt.options.length,
          fields: {
            tool_name: ASK_USER_QUESTION_TOOL_NAME,
            question_index: index,
            total_questions: prompts.length,
          },
        });
        emitQuestionRequestEvent(session.sessionId, request);
      },
      signal,
      () => {
        emitInteractionCancelled(session.sessionId, toolUseId);
        return { outcome: "cancelled" };
      },
    );

    if (outcome.outcome !== "answered") {
      setToolCallStatus(session, toolUseId, "failed", "Question cancelled");
      return {
        behavior: "deny",
        message: "Question cancelled",
        toolUseID: toolUseId,
      };
    }

    const selectedOptions = request.prompt.options.filter((option) =>
      outcome.selected_option_ids.includes(option.option_id),
    );
    if (
      outcome.selected_option_ids.length !== selectedOptions.length ||
      (!prompt.multiSelect && selectedOptions.length > 1)
    ) {
      setToolCallStatus(session, toolUseId, "failed", "Question answer was invalid");
      return {
        behavior: "deny",
        message: "Question answer was invalid",
        toolUseID: toolUseId,
      };
    }

    const annotation: QuestionResultAnnotation =
      deriveAnnotation(selectedOptions, outcome.annotation) ?? {};
    const answer =
      selectedOptions.length > 0
        ? selectedOptions.map((option) => option.label).join(", ")
        : (annotation.notes ?? "Skipped");
    answers[prompt.question] = answer;
    if (
      selectedOptions.length === 0 &&
      !annotation.notes &&
      session.sdkCapabilities?.has("ask_user_question_unanswered_v1")
    ) {
      annotation.unanswered = "skipped";
    }
    if (Object.keys(annotation).length > 0) {
      annotations[prompt.question] = annotation;
    }
    transcript.push({
      header: prompt.header,
      question: prompt.question,
      answer,
    });
    questionResults.push({
      question: prompt.question,
      header: prompt.header,
      question_index: index,
      total_questions: prompts.length,
      selected_options: selectedOptions.map((option) => ({
        option_id: option.option_id,
        label: option.label,
        ...(option.description ? { description: option.description } : {}),
        ...(option.preview ? { preview: option.preview } : {}),
      })),
      ...(Object.keys(annotation).length > 0
        ? {
            annotation: {
              ...(annotation.preview ? { preview: annotation.preview } : {}),
              ...(annotation.notes ? { notes: annotation.notes } : {}),
              ...(annotation.unanswered ? { unanswered: annotation.unanswered } : {}),
            },
          }
        : {}),
    });

    const summary = askUserQuestionTranscript(transcript);
    const completed = index + 1 >= prompts.length;
    const progressFields: ToolCallUpdateFields = {
      status: completed ? "completed" : "in_progress",
      raw_output: summary,
      content: [{ type: "content", content: { type: "text", text: summary } }],
      ...(completed
        ? {
            raw_input: askUserQuestionCompletedRawInput(
              prompts,
              answers,
              annotations,
              questionResults,
            ),
          }
        : {}),
    };
    emitToolCallUpdate(session, toolUseId, progressFields, "summary");
  }

  return {
    behavior: "allow",
    updatedInput: {
      ...inputData,
      answers,
      ...(Object.keys(annotations).length > 0 ? { annotations } : {}),
    },
    toolUseID: toolUseId,
  };
}
