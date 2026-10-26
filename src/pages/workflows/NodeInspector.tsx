import { useMemo } from "react";
import { Button, Checkbox, Input, Select, Switch, Textarea } from "@proxyshard/shardx-ui-kit";
import { Badge, Panel } from "../../shared/ui";
import { DeleteIcon } from "../../shared/icons";
import { useT } from "../../shared/i18n";
import { useWorkflows, type FieldSpec, type Node } from "../../entities/workflow";
import { useProfile } from "../../entities/profile";
import { useMail } from "../../entities/mail";

/// Property inspector for the selected node.
///
/// The form is generated from the catalog's `fields`, the same description the
/// backend validator reads. That is what keeps a node kind added in Rust from
/// needing a hand-written form here: the palette, the inspector and the
/// validator all read one list.
export function NodeInspector() {
  const t = useT();
  const wf = useWorkflows((s) => s.draft)!;
  const inspectId = useWorkflows((s) => s.inspectId);
  const setInspect = useWorkflows((s) => s.setInspect);
  const updateNode = useWorkflows((s) => s.updateNode);
  const removeNodes = useWorkflows((s) => s.removeNodes);
  const specFor = useWorkflows((s) => s.specFor);
  const selected = useWorkflows((s) => s.selectedNodeIds);
  const patchDraft = useWorkflows((s) => s.patchDraft);

  const node = useMemo(() => wf.nodes.find((n) => n.id === inspectId), [wf.nodes, inspectId]);
  const spec = node ? specFor(node.kind) : undefined;

  if (selected.length > 1 && !node) {
    return (
      <Panel className="flex h-fit max-h-[560px] flex-col overflow-y-auto p-3">
        <p className="text-label-xs text-text-strong-950">{t("{n} nodes selected", { n: selected.length })}</p>
        <Button
          variant="neutral"
          mode="stroke"
          size="xsmall"
          className="mt-2"
          leftIcon={<DeleteIcon className="size-4" />}
          onClick={() => removeNodes(selected)}
        >
          {t("Delete selected")}
        </Button>
        <VariablesEditor />
      </Panel>
    );
  }

  if (!node || !spec) {
    return (
      <Panel className="flex h-fit max-h-[560px] flex-col overflow-y-auto p-3">
        <p className="text-label-xs text-text-strong-950">{t("Nothing selected")}</p>
        <p className="mt-1 text-paragraph-xs text-text-soft-400">
          {t("Select a node on the canvas to edit it, or click one in the palette to add it.")}
        </p>
        <VariablesEditor />
      </Panel>
    );
  }

  return (
    <Panel className="flex max-h-[560px] flex-col overflow-y-auto">
      <div className="flex items-center gap-2 border-b border-stroke-soft-200 px-3 py-2">
        <div className="min-w-0 flex-1">
          <p className="truncate text-label-xs font-medium text-text-strong-950">{t(spec.label)}</p>
          <p className="truncate text-[11px] text-text-soft-400">{node.kind}</p>
        </div>
        <Button
          variant="neutral"
          mode="ghost"
          size="xsmall"
          aria-label={t("Delete node")}
          onClick={() => {
            removeNodes([node.id]);
            setInspect(null);
          }}
        >
          <DeleteIcon className="size-4" />
        </Button>
      </div>

      <div className="flex flex-col gap-2.5 p-3">
        <Input
          label={t("Label")}
          inputSize="small"
          value={node.title}
          placeholder={t(spec.label)}
          onChange={(e) => updateNode(node.id, { title: e.target.value })}
        />
        <p className="text-[11px] text-text-soft-400">{t(spec.summary)}</p>

        {spec.fields.map((field) => (
          <NodeField
            key={field.key}
            field={field}
            node={node}
            onChange={(value) =>
              updateNode(node.id, { params: { ...node.params, [field.key]: value } })
            }
          />
        ))}

        <div className="border-t border-stroke-soft-200 pt-2.5">
          <Checkbox
            label={t("Muted (kept on the canvas, skipped by the run)")}
            checked={node.disabled}
            onChange={(e) => updateNode(node.id, { disabled: e.target.checked })}
          />
        </div>

        <Textarea
          label={t("Note")}
          rows={2}
          value={node.note}
          onChange={(e) => updateNode(node.id, { note: e.target.value })}
        />

        <p className="text-[11px] text-text-soft-400">
          {t("Use {{name}} to substitute a variable, e.g. {{code}} or {{resp.json.items[0].id}}.")}
        </p>
      </div>

      <div className="border-t border-stroke-soft-200">
        <VariablesEditor />
      </div>

      <div className="border-t border-stroke-soft-200 p-3">
        <Input
          label={t("Workflow description")}
          inputSize="small"
          value={wf.description}
          onChange={(e) => patchDraft({ description: e.target.value })}
        />
      </div>
    </Panel>
  );
}

function NodeField({
  field,
  node,
  onChange,
}: {
  field: FieldSpec;
  node: Node;
  onChange: (value: unknown) => void;
}) {
  const t = useT();
  const profiles = useProfile((s) => s.profiles);
  const mailboxes = useMail((s) => s.mailboxes);
  const workflows = useWorkflows((s) => s.workflows);
  const raw = node.params[field.key];
  const asString = raw === undefined || raw === null ? "" : String(raw);

  const help = field.help ? <p className="mt-1 text-[11px] text-text-soft-400">{t(field.help)}</p> : null;

  if (field.kind === "bool") {
    return (
      <div>
        <Switch
          label={t(field.label)}
          checked={raw === true || raw === "true"}
          onChange={(on) => onChange(on)}
        />
        {help}
      </div>
    );
  }

  if (field.kind === "select") {
    return (
      <div>
        <Select
          label={t(field.label)}
          size="small"
          value={asString}
          onChange={onChange}
          // The value is the token the executor reads; only the label is
          // translated, so a Chinese UI still sends `equals` on the wire.
          options={field.options.map((o) => ({ value: o, label: t(o) }))}
        />
        {help}
      </div>
    );
  }

  // Picker-backed fields: the value is an id or a name, but the user should not
  // have to remember it.
  if (field.kind === "profile") {
    return (
      <div>
        <Select
          label={t(field.label)}
          size="small"
          value={asString}
          onChange={onChange}
          options={[
            { value: "", label: t("None — the run's environment") },
            ...profiles.map((p) => ({ value: p.id, label: p.name })),
          ]}
        />
        {help}
      </div>
    );
  }

  if (field.kind === "mailbox") {
    return (
      <div>
        <Select
          label={t(field.label)}
          size="small"
          value={asString}
          onChange={onChange}
          options={[
            { value: "", label: t("Whichever this run rented") },
            ...mailboxes.map((m) => ({ value: m.id, label: `${m.address} · ${m.provider}` })),
          ]}
        />
        {help}
      </div>
    );
  }

  if (field.kind === "workflow") {
    return (
      <div>
        <Select
          label={t(field.label)}
          size="small"
          value={asString}
          onChange={onChange}
          options={[
            { value: "", label: t("Pick a workflow…") },
            ...workflows.map((w) => ({ value: w.id, label: w.name })),
          ]}
        />
        {help}
      </div>
    );
  }

  const mono = field.kind === "selector" || field.kind === "json" || field.kind === "variable";

  return (
    <div>
      {field.kind === "textarea" || field.kind === "json" ? (
        <Textarea
          label={t(field.label) + (field.required ? " *" : "")}
          rows={field.kind === "json" ? 4 : 3}
          value={asString}
          placeholder={field.placeholder}
          onChange={(e) => onChange(e.target.value)}
        />
      ) : (
        <Input
          label={t(field.label) + (field.required ? " *" : "")}
          inputSize="small"
          type={field.kind === "number" ? "number" : "text"}
          value={asString}
          placeholder={field.placeholder}
          className={mono ? "mono" : undefined}
          onChange={(e) => onChange(field.kind === "number" ? Number(e.target.value) : e.target.value)}
        />
      )}
      {help}
    </div>
  );
}

/// Workflow-scoped variables: the values a run starts with.
function VariablesEditor() {
  const t = useT();
  const wf = useWorkflows((s) => s.draft)!;
  const patchDraft = useWorkflows((s) => s.patchDraft);

  const setVar = (i: number, p: Partial<(typeof wf.variables)[number]>) => {
    const variables = wf.variables.map((v, j) => (j === i ? { ...v, ...p } : v));
    patchDraft({ variables });
  };

  return (
    <div className="p-3">
      <div className="mb-2 flex items-center gap-2">
        <span className="text-label-xs font-medium text-text-strong-950">{t("Variables")}</span>
        <Badge color="gray" variant="lighter" size="small">
          {wf.variables.length}
        </Badge>
        <Button
          variant="neutral"
          mode="ghost"
          size="xsmall"
          className="ml-auto"
          onClick={() =>
            patchDraft({
              variables: [...wf.variables, { key: "", value: "", secret: false, note: "" }],
            })
          }
        >
          {t("Add")}
        </Button>
      </div>

      {wf.variables.length === 0 ? (
        <p className="text-[11px] text-text-soft-400">
          {t("Seeded before the trigger runs. Anything a node saves lands here too, so {{name}} works later in the flow.")}
        </p>
      ) : (
        <div className="flex flex-col gap-2">
          {wf.variables.map((v, i) => (
            <div key={i} className="rounded-lg bg-bg-weak-50 p-2">
              <div className="flex items-center gap-1">
                <Input
                  inputSize="small"
                  value={v.key}
                  placeholder={t("name")}
                  className="mono"
                  onChange={(e) => setVar(i, { key: e.target.value })}
                />
                <Button
                  variant="neutral"
                  mode="ghost"
                  size="xsmall"
                  aria-label={t("Remove")}
                  onClick={() => patchDraft({ variables: wf.variables.filter((_, j) => j !== i) })}
                >
                  <DeleteIcon className="size-3.5" />
                </Button>
              </div>
              <Input
                inputSize="small"
                value={typeof v.value === "string" ? v.value : JSON.stringify(v.value)}
                placeholder={t("value")}
                onChange={(e) => setVar(i, { value: e.target.value })}
              />
              <Checkbox
                label={t("Secret — masked in the run record")}
                checked={v.secret}
                onChange={(e) => setVar(i, { secret: e.target.checked })}
              />
            </div>
          ))}
        </div>
      )}
    </div>
  );
}
