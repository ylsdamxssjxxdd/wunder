export const readerActions = ['AdminOff', 'AdminOn', 'UserOff', 'UserOn'];

export function state(values) {
  const admin = values.admin ? '管理员允许' : '管理员停用';
  const user = values.user ? '用户允许' : '用户停用';
  const connection = values.connected ? '允许接入' : '阻止接入';
  return `${admin}、${user}，${connection}`;
}

const labels = {
  AdminOff: '管理员停用',
  AdminOn: '管理员开启',
  UserOff: '用户停用',
  UserOn: '用户开启'
};

export function step(action) {
  return labels[action] ?? action;
}
