<?php

namespace App\Models;

use App\Enums\WorkOrderState;
use App\Models\Concerns\BelongsToTeam;
use Illuminate\Database\Eloquent\Model;
use Illuminate\Database\Eloquent\Relations\BelongsTo;
use Illuminate\Database\Eloquent\Relations\HasMany;

class WorkOrder extends Model
{
    use BelongsToTeam;

    protected $guarded = [];

    protected $attributes = ['state' => 'draft'];

    protected $casts = ['state' => WorkOrderState::class];

    public function creator(): BelongsTo
    {
        return $this->belongsTo(User::class, 'created_by');
    }

    public function notes(): HasMany
    {
        return $this->hasMany(Note::class);
    }

    public function charges(): HasMany
    {
        return $this->hasMany(Charge::class);
    }
}
