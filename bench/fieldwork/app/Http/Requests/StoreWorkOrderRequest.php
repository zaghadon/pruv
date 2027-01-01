<?php

namespace App\Http\Requests;

use Illuminate\Foundation\Http\FormRequest;

class StoreWorkOrderRequest extends FormRequest
{
    public function rules(): array
    {
        return [
            'title' => 'required|string|max:120',
            'priority' => 'required|in:low,normal,high',
            'dueOn' => 'nullable|date',
        ];
    }
}
