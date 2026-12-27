export const historyTurns = 65;
export const historyPrompt = turn => `Archive sample ${String(turn).padStart(2, '0')}`;
export const historyReply = turn => `Archive note ${String(turn).padStart(2, '0')} is ready.`;

export function chatHistoryReply(prompt) {
  const match = /^Archive sample (\d{2})$/.exec(prompt);
  if (!match) return;
  const turn = Number(match[1]);
  if (turn > 0 && turn <= historyTurns) return historyReply(turn);
}

function report(week) {
  const east = 40 + week;
  const west = 60 - week;
  const note = `Keep the week ${week} readings for comparison.`;
  const chunks = [
    `## Irrigation week ${week}\n\nThe **east beds** used ${east} litres and the **west beds** used ${west}. ` +
      'Compare both gauges before adjusting the timers.\n\n',
    `| Line | Litres | Inspection |\n| --- | ---: | --- |\n| East | ${east} | Clear |\n| West | ${west} | Flush |\n\n` +
      `\`\`\`js\nconst litres = {east: ${east}, west: ${west}};\nconsole.log(litres.east + litres.west);\n\`\`\`\n\n`,
    `- Flush the west line before sunrise.\n- Record the next reading in \`water.csv\`.\n\n${note}\n\n`,
  ];
  return {chunks, note, csv: `line,litres\neast,${east}\nwest,${west}\n`};
}

export const orchardHistory = Array.from({length: 24}, (_, index) => {
  const {chunks, csv} = report(index + 1);
  return {prompt: `Check the irrigation log for week ${index + 1}`, path: `logs/week-${index + 1}.csv`,
    csv, reply: chunks.join('').trim()};
});
const sections = Array.from({length: 12}, (_, index) => report(orchardHistory.length + index + 1));
export const longChatTurn = {
  prompt: 'Compare the next twelve weeks of irrigation records',
  chunks: sections.flatMap(section => section.chunks),
  notes: sections.map(section => section.note),
};

export const compactChat = {prompt: 'Review the station map', reply: 'The map is ready.'};
export const liveChat = {
  prompt: 'Read the live archive note',
  first: 'Live archive note started.',
  growth: '\n\nThe sample record is complete.\n\nThe date has been checked.\n\nThe archive index has been updated.\n\nLive archive note complete.',
  latest: 'Live archive note complete.',
  release: 'chat-live-grow',
  finish: 'chat-live-finish',
};
