// -----------------------------------------------------------------------------
// ESSENTIAL PROCESS:
// Defines the interactive Telegram menu Action models, hierarchical callback
// handler registration, label collision disambiguation, and JSON menu serialization
// for TeleClient.
//
// DATA FLOW:
// 1. Input: Action trees registered via AddAction / UpdateActions.
// 2. Logic: Counts colliding leaf labels, registers full-path callbacks, and serializes rows.
// 3. Output: Telegram-compatible JSON menu payload sent over TeleRemoteService gRPC stream.
//
// KEY PARAMETERS:
// - Action: Public fluent menu element with optional SubMenu, InputPrompt, and Callback.
// -----------------------------------------------------------------------------

package teleremote

import (
	"encoding/json"
)

// -----------------------------------------------------------------------------
// Metadata Models (Internal for JSON parity)
// -----------------------------------------------------------------------------

type btnDef struct {
	Label       string   `json:"label"`
	Order       int      `json:"order,omitempty"`
	CmdType     int32    `json:"cmd_type,omitempty"`
	Payload     string   `json:"payload,omitempty"`
	InputPrompt string   `json:"input_prompt,omitempty"`
	Menu        []rowDef `json:"menu,omitempty"`
}

type rowDef struct {
	Order   int      `json:"order,omitempty"`
	Buttons []btnDef `json:"buttons"`
}

type menuEnvelope struct {
	Priority int      `json:"priority"`
	Rows     []rowDef `json:"rows"`
}

// -----------------------------------------------------------------------------
// Public Fluent API
// -----------------------------------------------------------------------------

// Action defines a single interactive element in the Telegram UI.
type Action struct {
	Label       string
	Order       int
	SubMenu     []Action
	InputPrompt string                   // If set, bot asks user for text input
	Callback    func(input string) error // Handler receives optional user text
}

// -----------------------------------------------------------------------------

// AddAction registers a new action or sub-menu tree.
func (tc *TeleClient) AddAction(a Action) {
	tc.mu.Lock()
	defer tc.mu.Unlock()
	tc.actions = append(tc.actions, a)
	tc.rebuildHandlersLocked()
}

// -----------------------------------------------------------------------------

// UpdateActions replaces all current actions and handlers.
func (tc *TeleClient) UpdateActions(actions []Action) {
	tc.mu.Lock()
	defer tc.mu.Unlock()
	tc.actions = actions
	tc.rebuildHandlersLocked()
}

// -----------------------------------------------------------------------------

func countLeafLabels(actions []Action, counts map[string]int) {
	for _, a := range actions {
		if len(a.SubMenu) == 0 && a.Callback != nil {
			counts[a.Label]++
		}
		if len(a.SubMenu) > 0 {
			countLeafLabels(a.SubMenu, counts)
		}
	}
}

func joinActionPath(prefix, label string) string {
	if prefix == "" {
		return label
	}
	return prefix + "/" + label
}

func (tc *TeleClient) rebuildHandlersLocked() {
	tc.handlers = make(map[string]func(string) error)
	counts := make(map[string]int)
	countLeafLabels(tc.actions, counts)
	for _, a := range tc.actions {
		tc.registerHandlersRecursive(a, "", counts)
	}
}

func (tc *TeleClient) registerHandlersRecursive(a Action, prefix string, counts map[string]int) {
	fullPath := joinActionPath(prefix, a.Label)
	if len(a.SubMenu) == 0 && a.Callback != nil {
		tc.handlers[fullPath] = a.Callback
		if counts[a.Label] <= 1 {
			tc.handlers[a.Label] = a.Callback
		}
	}
	for _, sub := range a.SubMenu {
		tc.registerHandlersRecursive(sub, fullPath, counts)
	}
}

// -----------------------------------------------------------------------------

// GenerateMenuJSON returns the structured JSON representation of the action tree.
func (tc *TeleClient) GenerateMenuJSON() string {
	tc.mu.RLock()
	defer tc.mu.RUnlock()

	counts := make(map[string]int)
	countLeafLabels(tc.actions, counts)

	rows := make([]rowDef, 0, len(tc.actions))
	for _, a := range tc.actions {
		btn := tc.convertActionToBtn(a, "", counts)
		row := rowDef{Buttons: []btnDef{btn}}
		if a.Order > 0 {
			row.Order = a.Order
		}
		rows = append(rows, row)
	}

	if tc.priority > 0 {
		data, _ := json.Marshal(menuEnvelope{
			Priority: tc.priority,
			Rows:     rows,
		})
		return string(data)
	}

	data, _ := json.Marshal(rows)
	return string(data)
}

// -----------------------------------------------------------------------------

func (tc *TeleClient) convertActionToBtn(a Action, prefix string, counts map[string]int) btnDef {
	fullPath := joinActionPath(prefix, a.Label)
	btn := btnDef{
		Label:       a.Label,
		InputPrompt: a.InputPrompt,
	}
	if a.Order > 0 {
		btn.Order = a.Order
	}

	if len(a.SubMenu) > 0 || a.Callback == nil {
		subRows := make([]rowDef, 0, len(a.SubMenu))
		for _, subA := range a.SubMenu {
			subBtn := tc.convertActionToBtn(subA, fullPath, counts)
			subRow := rowDef{Buttons: []btnDef{subBtn}}
			if subA.Order > 0 {
				subRow.Order = subA.Order
			}
			subRows = append(subRows, subRow)
		}
		btn.Menu = subRows
	} else {
		btn.CmdType = 99
		if counts[a.Label] > 1 {
			btn.Payload = fullPath
		} else {
			btn.Payload = a.Label
		}
	}

	return btn
}
