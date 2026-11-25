"""工作台统一操作入口与弹窗样例的模板契约。"""
from pathlib import Path


ROOT = Path(__file__).resolve().parents[1]
TEMPLATES = ROOT / "app" / "oams" / "templates"


def test_work_item_action_uses_the_shared_modal_and_permission_gate():
    page = (TEMPLATES / "department_workbench.html").read_text(encoding="utf-8")
    components = (TEMPLATES / "modules" / "partials" / "components.html").read_text(encoding="utf-8")

    assert '{% from "modules/partials/components.html" import modal, modal_button %}' in page
    assert "if can_manage_work_items and create_work_item_operation" in page
    assert 'modal_button("create-work-item", create_work_item_operation.label, variant="btn", fallback_href="/admin/work-items")' in page
    assert '{% call modal("create-work-item", create_work_item_operation.title, compact=true, class_name="wh-work-item-modal") %}' in page
    assert 'macro modal(id, title, compact=false, class_name="")' in components
    assert 'action="/admin/work-items"' in page
    assert 'data-wh-drawer-open="{{ id }}"' in components
    assert '<path d="M18 6 6 18"/>' in components
    assert '<path d="m6 6 12 12"/>' in components
    assert 'macro modal_button(id, label, variant="wh-btn-line"' in components
    demo = (ROOT / "data" / "neutral-demo-ga-parcel-lookup.json").read_text(encoding="utf-8")
    assert '"type": "create_work_item"' in demo


def test_work_item_form_is_not_left_as_a_second_bottom_card():
    page = (TEMPLATES / "department_workbench.html").read_text(encoding="utf-8")

    assert page.count('modal("create-work-item", create_work_item_operation.title, compact=true, class_name="wh-work-item-modal")') == 1
    assert page.count('action="/admin/work-items"') == 1
    assert "<strong>新建工作项</strong>" not in page


def test_modal_button_keeps_a_real_link_when_the_dialog_is_unavailable():
    components = (TEMPLATES / "modules" / "partials" / "components.html").read_text(encoding="utf-8")

    assert 'macro modal_button(id, label' in components
    assert 'href="{{ fallback_href }}"' in components
    assert "if (target && target.showModal)" in components
    assert "event.preventDefault();" in components
    assert 'macro drawer_button(id, label, variant="wh-btn-sm"' in components
    assert 'macro modal(id, title, compact=false, class_name="")' in components


def test_work_item_compact_layout_is_opt_in():
    page = (TEMPLATES / "department_workbench.html").read_text(encoding="utf-8")
    css = (ROOT / "app/oams/static/oams-modules.css").read_text(encoding="utf-8")
    assert 'class="field wh-work-item-form"' in page
    assert 'class="wh-work-item-submit"' in page
    assert '.wh-modal-compact { height: auto; }' in css
    assert '.wh-work-item-form > .wh-work-item-submit { align-self: flex-end; }' in css
    assert '.wh-work-item-modal .wh-drawer-head { border-bottom: 0; padding-bottom: 0; }' in css
    assert '.wh-work-item-modal .wh-drawer-body { padding-top: 0; }' in css
    assert '.wh-work-item-modal .sub { margin-top: 0; margin-bottom: 8px; }' in css
    assert '.wh-work-item-modal .wh-work-item-form > .wh-work-item-submit { margin-top: 12px; }' in css
    assert '.wh-modal .wh-drawer-head { display: flex; align-items: center; justify-content: space-between; gap: 12px;\n  flex: none; padding: 16px; border-bottom: 1px solid var(--oams-line); }' in css
