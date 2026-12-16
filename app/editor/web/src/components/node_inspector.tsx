import { TransformValues } from './transform_values';
import type { NodeDetailsDto } from '../protocol/generated';
import type { ObjectDetailsStatus } from '../state/use_editor_session';

interface NodeInspectorProps {
  /** 当前 Web inspector focus 对应的 owned CPU scene 投影。 */
  details: NodeDetailsDto | null;

  /** 详情查询状态；它只描述 Web 投影，不表示 render-side node GPU ready。 */
  status: ObjectDetailsStatus;
  materialId: string | null;
  onSelectMaterial(id: string): void;
}

/**
 * 当前 Web inspector focus 的只读 node 信息面板。
 *
 * 面板不拥有 scene selection，也不发送 World mutation。完整 opaque ID 始终保留用于
 * 重名消歧，名称只负责主展示；material 顺序显式显示 submesh index，避免页面建立
 * 另一套 binding 关系。
 */
export function NodeInspector({ details, status, materialId, onSelectMaterial }: NodeInspectorProps) {
  const statusLabel = status === 'loading' ? 'Refreshing…' : details ? 'World state' : 'No focus';
  const transformRows = details?.transform ? [
    { label: 'Location', values: details.transform.location, unit: '' },
    { label: 'Rotation', values: details.transform.rotation_degrees, unit: '°', hint: 'XYZ intrinsic' },
    { label: 'Scale', values: details.transform.scale, unit: '' },
  ] : [];

  return (
    <section className="panel node-inspector" aria-labelledby="node-inspector-title">
      <div className="panel-heading">
        <h2 id="node-inspector-title">Node Inspector</h2>
        <span className={status === 'loading' ? 'node-state node-state--loading' : 'node-state'}>
          <span className="status-dot" />
          {statusLabel}
        </span>
      </div>

      {details ? (
        <div className="node-details">
          <section className="node-detail-section">
            <h3>{details.name}</h3>
            <code title={details.node_id}>{details.node_id}</code>
          </section>

          <section className="node-detail-section">
            <h3>World Transform</h3>
            {details.transform ? (
              <dl className="transform-trs">
                {transformRows.map(({ label, values, unit, hint }) => (
                  <div className="transform-row" key={label}>
                    <dt>{label}{hint && <small>{hint}</small>}</dt>
                    <dd>
                      <TransformValues label={label} values={values} unit={unit} />
                    </dd>
                  </div>
                ))}
              </dl>
            ) : (
              <p className="node-detail-note transform-unavailable">该变换无法完整表示为 TRS</p>
            )}
          </section>

          <section className="node-detail-section">
            <h3>Mesh</h3>
            {details.mesh ? <><strong>{details.mesh.name}</strong>
            <code title={details.mesh.mesh_id}>{details.mesh.mesh_id}</code></> : <span>No mesh</span>}
          </section>

          <section className="node-detail-section">
            <h3>Material Bindings</h3>
            {details.materials.length > 0 ? (
              <ol className="material-binding-list">
                {details.materials.map((binding) => (
                  <li key={binding.submesh_index}>
                    <span className="binding-index">Submesh {binding.submesh_index}</span>
                    <button type="button" className="material-binding-button" aria-pressed={materialId === binding.material_id} onClick={() => onSelectMaterial(binding.material_id)}>{binding.name}</button>
                    <code title={binding.material_id}>{binding.material_id}</code>
                  </li>
                ))}
              </ol>
            ) : (
              <p className="node-detail-note">No material bindings.</p>
            )}
          </section>
        </div>
      ) : (
        <NodeInspectorEmptyState status={status} />
      )}
    </section>
  );
}

function NodeInspectorEmptyState({ status }: { status: ObjectDetailsStatus }) {
  const content = status === 'loading'
    ? ['Loading node…', 'Reading the current CPU World projection.']
    : status === 'stale'
      ? ['Node no longer exists', 'Choose another node from the scene list.']
      : status === 'error'
        ? ['Node details unavailable', 'Review the status bar, then retry the selection.']
        : ['No node inspected', 'Choose a node from the scene list or pick a surface in the viewport.'];

  return (
    <div className="selection-empty">
      <h3>{content[0]}</h3>
      <p>{content[1]}</p>
    </div>
  );
}
