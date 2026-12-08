console.log('test1:', JSON.stringify('abc 123 def'.match(/\d\d\d/)));
console.log('test2:', JSON.stringify('[INFO] Client online: x (ade65819-83c...)'.match(/\[Client (online|offline)\]/)));
console.log('test3:', JSON.stringify('host (ade65819-83c...)'.match(/\(([0-9a-z\-]{12})/)));
const L = 'Dec 05 00:00:30 baowenku.com python3[1004876]: 2026-12-05 00:00:30,966 [INFO] Client online: appledeMacBook-Pro-3.local (ade65819-83c...)';
console.log('test4:', JSON.stringify(L.match(/\[Client (online|offline)\]: (.*) \(([0-9a-z\-]{12})/)));
console.log('test5:', JSON.stringify(L.match(/(\d\d:\d\d:\d\d)/)));
