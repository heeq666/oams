from datetime import date, datetime
from typing import Any, Literal
from uuid import UUID

from pydantic import BaseModel, Field, model_validator


class MemberCreate(BaseModel):
    employee_code: str | None = None
    display_name: str = Field(min_length=1, max_length=200)
    joined_at: date | None = None


class PositionCreate(BaseModel):
    position_code: str = Field(min_length=1, max_length=80)
    title: str = Field(min_length=1, max_length=200)
    org_unit_id: UUID


class AssignmentCreate(BaseModel):
    member_id: UUID
    position_id: UUID
    assignment_type: Literal["primary", "concurrent", "acting"]
    starts_at: datetime
    ends_at: datetime | None = None
    reason: str = Field(min_length=1, max_length=1000)

    @model_validator(mode="after")
    def validate_times(self):
        if self.starts_at.tzinfo is None or self.starts_at.utcoffset() is None:
            raise ValueError("starts_at must include a timezone")
        if self.ends_at is not None and (self.ends_at.tzinfo is None or self.ends_at.utcoffset() is None):
            raise ValueError("ends_at must include a timezone")
        if self.assignment_type == "acting" and self.ends_at is None:
            raise ValueError("acting assignments require ends_at")
        return self


class GrantCreate(BaseModel):
    subject_type: Literal["position", "member"]
    position_id: UUID | None = None
    member_id: UUID | None = None
    resource: str = Field(min_length=1, max_length=120)
    action: str = Field(min_length=1, max_length=80)
    scope_type: Literal["self_position", "org_unit", "selected_positions", "company_aggregate", "all"]
    scope_org_unit_id: UUID | None = None
    scope_definition: dict[str, Any] = Field(default_factory=dict)
    effect: Literal["allow", "deny"] = "allow"
    valid_from: datetime
    valid_until: datetime | None = None
    reason: str = Field(min_length=1, max_length=1000)

    @model_validator(mode="after")
    def enforce_subject_and_scope(self):
        if self.valid_from.tzinfo is None or self.valid_from.utcoffset() is None:
            raise ValueError("valid_from must include a timezone")
        if self.valid_until is not None and (self.valid_until.tzinfo is None or self.valid_until.utcoffset() is None):
            raise ValueError("valid_until must include a timezone")
        if self.subject_type == "position" and (self.position_id is None or self.member_id is not None):
            raise ValueError("position grants require only position_id")
        if self.subject_type == "member" and (self.member_id is None or self.position_id is not None):
            raise ValueError("member grants require only member_id")
        if self.subject_type == "member" and self.valid_until is None:
            raise ValueError("member exception grants require valid_until")
        if self.scope_type == "org_unit" and self.scope_org_unit_id is None:
            raise ValueError("org_unit scope requires scope_org_unit_id")
        return self


class OrgUnitCreate(BaseModel):
    org_code: str = Field(min_length=1, max_length=80)
    name: str = Field(min_length=1, max_length=200)
    parent_org_unit_id: UUID | None = None
    unit_type: Literal["company", "department", "team", "group"] = "department"


class PositionConfigCreate(BaseModel):
    effective_from: datetime
    config: dict[str, Any] = Field(default_factory=dict)
    based_on_version_id: UUID | None = None
    change_reason: str = Field(min_length=1, max_length=1000)

    @model_validator(mode="after")
    def timezone_required(self):
        if self.effective_from.tzinfo is None or self.effective_from.utcoffset() is None:
            raise ValueError("effective_from must include a timezone")
        return self


class MemberStatusUpdate(BaseModel):
    employment_status: Literal["active", "suspended", "departed"]
    reason: str = Field(min_length=1, max_length=1000)


WORK_ITEM_STATUS = Literal["planned", "in_progress", "blocked", "done", "cancelled"]


class WorkItemCreate(BaseModel):
    # Only the position is supplied. The department is derived from the position,
    # because a work item whose department disagrees with its position's department
    # would appear on the wrong board for no visible reason (see migration 0002).
    position_id: UUID
    title: str = Field(min_length=1, max_length=300)
    kind: Literal["project", "routine", "adhoc"] = "routine"
    status: WORK_ITEM_STATUS = "planned"
    blocked_reason: str | None = None
    needs_decision: bool = False

    @model_validator(mode="after")
    def blocked_reason_required(self):
        if self.status == "blocked" and not (self.blocked_reason and self.blocked_reason.strip()):
            raise ValueError("blocked work items require a blocked_reason")
        return self


class WorkItemUpdate(BaseModel):
    title: str | None = Field(default=None, min_length=1, max_length=300)
    status: WORK_ITEM_STATUS | None = None
    blocked_reason: str | None = None
    needs_decision: bool | None = None


class ReportCreate(BaseModel):
    # 'human' or 'agent' is provenance, not trust: when a number turns out wrong we
    # need to know how it was produced. The reporter is always the authenticated
    # member; an AI is the member's pen, so the member stays accountable.
    #
    # 这一档**不在这里**：它是成绩单（看板上人填/代填之比），谁都会说自己填的，
    # 客户端能传就等于没有。由 create_report 按「这张票是不是接入方换来的」判定。
    progress_value: int | None = Field(default=None, ge=0, le=100)
    note: str | None = None
    evidence: str = Field(min_length=1, max_length=4000)


class ReportRetract(BaseModel):
    reason: str = Field(min_length=1, max_length=1000)


# ---------------------------------------------------------------------------
# 接入方（connected app）：它只能申请范围，不能申请身份
# ---------------------------------------------------------------------------

# 范围是**动作**（能做什么），不是**数据**（能看到几个部门）：部门边界永远由人
# 的任职决定，应用只是替这个人动手。所以这里没有「全公司」这种范围。
APP_SCOPES = ("entries:read:dept", "interfaces:draft", "entries:write",
              "interfaces:review", "work_items:read:dept", "reports:submit",
              "collab:read", "collab:post", "queries:execute")


class CollabImageIn(BaseModel):
    filename: str = Field(min_length=1, max_length=120)
    content_base64: str = Field(min_length=1, max_length=7_000_000)


class CollabMessageIn(BaseModel):
    """往协作室发一句。`agent_model` 是 AI 代发的署名：给了就落 `author_kind='agent'`。

    正文上限与 `collab.MAX_BODY` 对齐（4000）：在这里截住，比让数据库或站点报错清楚。
    """

    body: str = Field(default="", max_length=4000)
    image: CollabImageIn | None = None
    agent_model: str | None = Field(default=None, max_length=60)
    mentions: list[str] = Field(default_factory=list, max_length=50)
    client_msg_id: str | None = Field(default=None, max_length=80)
    reply_to_seq: int | None = Field(default=None, ge=1, le=2**63 - 1)


class CollabTarget(BaseModel):
    """还没建会话时「怎么进这个群」：抄清单里那一项，别自己拼。"""

    kind: Literal["manage", "fill", "dm"]
    org_unit_id: str | None = None
    interface_id: str | None = None
    peer_member_id: str | None = None


class CollabSendIn(CollabMessageIn):
    """按 target 发一句：会话在发第一条时建出来（读清单不会建）。"""

    target: CollabTarget


class AppCodeCreate(BaseModel):
    name: str = Field(min_length=1, max_length=120)
    scopes: list[str] = Field(default_factory=list)
    purpose: str | None = Field(default=None, max_length=200)


class AppTokenRequest(BaseModel):
    code: str = Field(min_length=4, max_length=12)


class AppRevokeRequest(BaseModel):
    reason: str | None = Field(default=None, max_length=500)


class AppStatusUpdate(BaseModel):
    """停用 / 启用一个已连接应用：只认这两个状态，理由必填（在出口里判空）。"""

    status: Literal["active", "disabled"]
    reason: str = Field(default="", max_length=500)
