import assert from "node:assert/strict";
import test from "node:test";
import { projectConditions, SupervisorMessage, supervisorStatusText, SUPERVISOR_LIMITS, type SupervisorReport } from "./supervisor";

test("portfolio conditions overlap and absent coverage never implies health", () => {
  assert.deepEqual(projectConditions({reports: [], blocked: false, failed: false, needsDecision: false}), ["unknown"]);
  assert.deepEqual(projectConditions({reports: [], blocked: true, failed: true, needsDecision: true}), ["blocked", "needs_decision", "at_risk"]);
  assert.deepEqual(projectConditions({reports: [{} as SupervisorReport], blocked: false, failed: false, needsDecision: false}), ["healthy"]);
});
test("escalation replies require an explicit originating project", () => {
  assert.equal(SupervisorMessage.safeParse({text: "Proceed", requestKey: "one", sourceSeq: 7}).success, false);
  assert.equal(SupervisorMessage.safeParse({text: "Proceed", requestKey: "one", sourceSeq: 7, projectId: "project-one"}).success, true);
  assert.equal(SupervisorMessage.safeParse({text: " ", requestKey: "one"}).success, false);
});
test("empty portfolio and missing PM reports are honest about coverage and powers", () => {
  const overview = {readAt: "now", limits: SUPERVISOR_LIMITS, projects: [], attentionCount: 0, delegations: []};
  assert.match(supervisorStatusText(overview), /No projects/);
  assert.match(SUPERVISOR_LIMITS, /queued instruction is not a completed outcome/);
  assert.match(supervisorStatusText({...overview, projects: [{id: "one",name: "One",stage: "active",conversationId: null,conditions: ["unknown"],reports: [],activeWork: 1,sourceAt: null,coverage: "missing"}]}), /health is unknown/);
});
